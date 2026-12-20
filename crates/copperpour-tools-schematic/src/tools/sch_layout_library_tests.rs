use super::{Sheet, assert_verdict, compare, handler};
use crate::hex::sha256_hex;
use copperpour_sexp::SexpNode;
use serde_json::{Value, json};
use std::fs;

fn fixture(name: &str) -> Sheet {
    let (parent, sha256, edits): (&str, &str, &[(&str, &str)]) = match name {
        "pin-unit-order" => (
            "baseline",
            "eec3683ed40da5f50e3939010725acad1d22ae7079ea793374da93b7631b9dc8",
            &[("(at -2.54 7.62 270)", "(at -3.81 7.62 270)")],
        ),
        "stack-before" => (
            "baseline",
            "ccf02cdcdf83b98393fa58fe2c03327114c82a40e09082a92d44a61aae622972",
            &[
                ("(number \"8\"", "(number \"[8,9]\""),
                ("(pin \"8\"", "(pin \"[8,9]\""),
            ],
        ),
        "stack-after" => (
            "baseline",
            "127dadb05554ddc04e957c44d2ffd55cadd54df4712aa0c3e78ad7c297727eef",
            &[
                ("(number \"8\"", "(number \"[8-9]\""),
                ("(pin \"8\"", "(pin \"[8-9]\""),
            ],
        ),
        "secondary-b" => (
            "secondary-base",
            "91be71fbb5ed4749ade7223ca85c0aa3a01e21f565ed8861de94d4e32904ecfd",
            &[(
                "(symbol \"LM358_1_2_1\"",
                "(symbol \"LM358_1_2_1\"\n\t\t\t\t(unit_name \"Audit B\")",
            )],
        ),
        "secondary-c" => (
            "secondary-base",
            "c4599777e0a07ad8d084a475954dcea3122a3d23486f82dd93c3bbd8bd378f52",
            &[(
                "(symbol \"LM358_1_3_1\"",
                "(symbol \"LM358_1_3_1\"\n\t\t\t\t(unit_name \"Audit C\")",
            )],
        ),
        _ => return saved_fixture(name),
    };
    let sheet = saved_fixture(parent);
    let mut text = fs::read_to_string(&sheet.path).unwrap();
    for (before, after) in edits {
        assert_eq!(text.matches(before).count(), 1, "{name}: {before}");
        text = text.replacen(before, after, 1);
    }
    // The test input must be byte-identical to the recorded KiCad 10.0.8 save.
    assert_eq!(sha256_hex(text.as_bytes()), sha256, "{name}");
    fs::write(&sheet.path, text).unwrap();
    sheet
}

fn saved_fixture(name: &str) -> Sheet {
    Sheet::input(&format!("layout_library_kicad10/{name}/metadata.kicad_sch"))
}

async fn expect_change(before: &str, after: &str, reason: &str) {
    let result = compare(&handler().await, &fixture(before), &fixture(after), &[]).await;
    assert_eq!(
        result["reasons"],
        json!([format!(
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) {reason}"
        )]),
        "{result}"
    );
    assert_verdict(&result, "blocked");
}

macro_rules! case {
    ($test:ident, $before:literal => $after:literal, $reason:literal) => {
        #[tokio::test]
        async fn $test() {
            expect_change($before, $after, $reason).await;
        }
    };
    ($test:ident, $after:literal, $reason:literal) => {
        case!($test, "baseline" => $after, $reason);
    };
}

case!(
    duplicate_jumper_flag,
    "duplicate-jumper",
    "changed duplicate_pin_numbers_are_jumpers"
);
case!(jumper_groups, "jumper-group", "changed jumper pin groups");
case!(
    unplaced_unit_name,
    "unit-name",
    "changed embedded unit name in \"LM358_2_1\""
);
case!(
    unplaced_pin_number,
    "unit-pin-number",
    "changed embedded pin records in \"LM358_2_1\""
);
case!(
    unplaced_pin_position,
    "pin-unit-x-order",
    "changed embedded pin records in \"LM358_3_1\""
);
case!(
    unit_membership,
    "pin-unit-membership",
    "changed embedded unit or body style records"
);
case!(
    library_field,
    "libpart-field",
    "changed embedded library fields"
);
case!(
    base_pin_name,
    "libpart-pin-name",
    "changed embedded pin records in \"LM358_3_1\""
);
case!(
    lib_name_identity,
    "lib-name",
    "changed embedded library identity (lib_name)"
);
case!(
    alias_pin_type,
    "lib-name" => "alias-pin-type",
    "changed embedded pin records in \"LM358_1_3_1\""
);

async fn expect_no_export_change(before: &str, after: &str) {
    let result = compare(&handler().await, &fixture(before), &fixture(after), &[]).await;
    assert_verdict(&result, "unchanged");
    assert_eq!(result["reasons"], json!([]), "{result}");
}

#[tokio::test]
async fn an_unplaced_pin_move_can_preserve_export_order() {
    expect_no_export_change("baseline", "pin-unit-order").await;
}

#[tokio::test]
async fn an_isolated_unplaced_stack_can_use_either_spelling() {
    expect_no_export_change("stack-before", "stack-after").await;
}

#[tokio::test]
async fn the_unused_slot_name_in_a_secondary_alias_can_change() {
    expect_no_export_change("secondary-base", "secondary-c").await;
}

#[tokio::test]
async fn a_secondary_alias_still_supplies_its_placed_unit_name() {
    let result = compare(
        &handler().await,
        &fixture("secondary-base"),
        &fixture("secondary-b"),
        &[],
    )
    .await;
    assert_verdict(&result, "blocked");
    assert_eq!(
        result["reasons"],
        json!([
            "symbol eeaaa6d0-0c8a-4106-9515-482a6ea7cab2 (U1) changed embedded unit name in \"LM358_1_2_1\""
        ]),
        "{result}"
    );
}

const METADATA: (&str, &str) = ("layout_embedded_metadata_kicad10", "embedded_metadata");
const ALTERNATES: (&str, &str) = ("layout_pin_alternates_kicad10", "pin_alternate_exports");

async fn compare_export_pair((dir, file): (&str, &str), candidate: &str) -> Value {
    let sheet = |name| Sheet::input(&format!("{dir}/{name}/{file}.kicad_sch"));
    compare(&handler().await, &sheet("baseline"), &sheet(candidate), &[]).await
}

macro_rules! export_case {
    ($test:ident, $fixture:ident, $candidate:literal, $subject:literal, $reason:literal) => {
        #[tokio::test]
        async fn $test() {
            let result = compare_export_pair($fixture, $candidate).await;
            assert_eq!(
                result["reasons"],
                json!([concat!("symbol ", $subject, " ", $reason)]),
                "{result}"
            );
            assert_verdict(&result, "blocked");
        }
    };
}

export_case!(
    embedded_description,
    METADATA,
    "description",
    "f643c1b4-2c6d-4db5-a420-0da5148bd03d (U1)",
    "changed embedded Description"
);
export_case!(
    embedded_keywords,
    METADATA,
    "keywords",
    "f643c1b4-2c6d-4db5-a420-0da5148bd03d (U1)",
    "changed embedded ki_keywords"
);
export_case!(
    embedded_footprint_filters,
    METADATA,
    "filters",
    "f643c1b4-2c6d-4db5-a420-0da5148bd03d (U1)",
    "changed embedded ki_fp_filters"
);
export_case!(
    selected_pin_function,
    ALTERNATES,
    "function-only",
    "b31f35cd-86f4-4dec-85c9-71ff2471b2af (U2)",
    "changed pin 2 function"
);
export_case!(
    selected_pin_electrical_type,
    ALTERNATES,
    "type-only",
    "b31f35cd-86f4-4dec-85c9-71ff2471b2af (U2)",
    "changed pin 2 electrical type"
);

#[tokio::test]
async fn unused_alternate_keeps_metadata_comparable() {
    let result = compare_export_pair(ALTERNATES, "unused-alternate").await;
    assert_eq!(result["reasons"], json!([]), "{result}");
    assert_verdict(&result, "unchanged");
}

fn fixture_tree((dir, file): (&str, &str)) -> SexpNode {
    Sheet::input(&format!("{dir}/baseline/{file}.kicad_sch")).tree()
}

fn children(node: &mut SexpNode) -> &mut Vec<SexpNode> {
    let SexpNode::List(children) = node else {
        panic!("expected list, got {node:?}")
    };
    children
}

fn child<'a>(node: &'a mut SexpNode, head: &str) -> &'a mut SexpNode {
    children(node)
        .iter_mut()
        .find(|item| item.head() == Some(head))
        .unwrap()
}

fn definition(tree: &mut SexpNode) -> &mut SexpNode {
    child(child(tree, "lib_symbols"), "symbol")
}

fn record(head: &str, values: Vec<SexpNode>) -> SexpNode {
    SexpNode::List(
        std::iter::once(SexpNode::Atom(head.to_owned()))
            .chain(values)
            .collect(),
    )
}

fn changed_metadata(before: &SexpNode, after: &SexpNode) -> Vec<String> {
    // These parser edge cases are transient tree edits, never candidate files.
    // A KiCad resave collapses repeated cache blocks and body-style setters.
    super::super::gate(
        before,
        after,
        &[],
        super::super::NetComparison::Layout,
        || None,
    )
}

fn embedded_unit<'a>(library: &'a mut SexpNode, key: &str) -> &'a mut SexpNode {
    children(library)
        .iter_mut()
        .find(|unit| {
            unit.head() == Some("symbol") && unit.get(1).and_then(SexpNode::as_str) == Some(key)
        })
        .unwrap()
}

fn embedded_pin<'a>(unit: &'a mut SexpNode, number: &str) -> &'a mut SexpNode {
    children(unit)
        .iter_mut()
        .find(|pin| pin.head() == Some("pin") && pin.find_str("number") == Some(number))
        .unwrap()
}

#[test]
fn a_second_stack_requires_exact_pin_comparison() {
    stack_overlap_requires_exact_pins("[8,10]");
}

#[test]
fn a_stack_overlapping_a_scalar_pin_requires_exact_pin_comparison() {
    stack_overlap_requires_exact_pins("9");
}

fn stack_overlap_requires_exact_pins(other_number: &str) {
    let mut before = fixture("stack-before").tree();
    let mut after = fixture("stack-after").tree();
    for sheet in [&mut before, &mut after] {
        let unit = embedded_unit(definition(sheet), "LM358_3_1");
        let pin = embedded_pin(unit, "4");
        children(child(pin, "number"))[1] = SexpNode::Str(other_number.to_owned());
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn coincident_kicad_positions_require_exact_pin_comparison() {
    let mut before = fixture("baseline").tree();
    let unit = embedded_unit(definition(&mut before), "LM358_3_1");
    let y = {
        let pin = embedded_pin(unit, "4");
        let at = child(pin, "at");
        at.get(2).unwrap().clone()
    };
    let at = children(child(embedded_pin(unit, "8"), "at"));
    at[1] = SexpNode::Atom("-2.54001".to_owned());
    at[2] = y;

    let mut after = before.clone();
    let unit = embedded_unit(definition(&mut after), "LM358_3_1");
    let at = children(child(embedded_pin(unit, "8"), "at"));
    at[1] = SexpNode::Atom("-2.54002".to_owned());

    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn a_pin_move_with_an_invalid_orientation_requires_exact_pin_comparison() {
    let mut before = fixture("baseline").tree();
    let mut after = fixture("pin-unit-order").tree();
    // Both angles match, so only the KiCad angle validation can refuse.
    for sheet in [&mut before, &mut after] {
        let unit = embedded_unit(definition(sheet), "LM358_3_1");
        let at = children(child(embedded_pin(unit, "8"), "at"));
        at[3] = SexpNode::Atom("45".to_owned());
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn a_pin_move_with_a_rotation_requires_exact_pin_comparison() {
    let before = fixture("baseline").tree();
    let mut after = fixture("pin-unit-order").tree();
    let unit = embedded_unit(definition(&mut after), "LM358_3_1");
    let at = children(child(embedded_pin(unit, "8"), "at"));
    at[3] = SexpNode::Atom("90".to_owned());
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn a_second_order_preserving_pin_move_requires_exact_pin_comparison() {
    let before = fixture("baseline").tree();
    let mut after = fixture("pin-unit-order").tree();
    let unit = embedded_unit(definition(&mut after), "LM358_3_1");
    children(child(embedded_pin(unit, "4"), "at"))[1] = SexpNode::Atom("-1.27".to_owned());
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn an_unchecked_schematic_format_requires_exact_pin_comparison() {
    let mut before = fixture("baseline").tree();
    let mut after = fixture("pin-unit-order").tree();
    for sheet in [&mut before, &mut after] {
        children(child(sheet, "version"))[1] = SexpNode::Atom("20250114".to_owned());
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn a_stack_number_with_extra_tokens_requires_exact_pin_comparison() {
    let mut before = fixture("stack-before").tree();
    let mut after = fixture("stack-after").tree();
    for (sheet, number) in [(&mut before, "[8,9]"), (&mut after, "[8-9]")] {
        let unit = embedded_unit(definition(sheet), "LM358_3_1");
        let number = child(embedded_pin(unit, number), "number");
        children(number).push(SexpNode::Str("extra".to_owned()));
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn an_unconnected_placed_pin_still_uses_exact_pin_comparison() {
    let before = fixture("baseline").tree();
    let mut after = before.clone();
    let unit = embedded_unit(definition(&mut after), "LM358_1_1");
    let at = children(child(embedded_pin(unit, "3"), "at"));
    at[2] = SexpNode::Atom("2.55".to_owned());
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_1_1\"",
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed pin 3 electrical type",
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed pin 3 function",
        ]
    );
}

#[test]
fn a_secondary_alias_missing_its_placed_slot_requires_exact_names() {
    let mut before = fixture("secondary-base").tree();
    let mut after = fixture("secondary-c").tree();
    for sheet in [&mut before, &mut after] {
        let alias = embedded_unit(child(sheet, "lib_symbols"), "LM358_1");
        children(alias).retain(|record| {
            record.head() != Some("symbol")
                || record.get(1).and_then(SexpNode::as_str) != Some("LM358_1_2_1")
        });
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol eeaaa6d0-0c8a-4106-9515-482a6ea7cab2 (U1) changed embedded unit name in \"LM358_1_3_1\""
        ]
    );
}

#[test]
fn a_unit_name_with_an_extra_token_requires_exact_names() {
    let before = fixture("secondary-base").tree();
    let mut after = fixture("secondary-c").tree();
    let alias = embedded_unit(child(&mut after, "lib_symbols"), "LM358_1");
    let unit = embedded_unit(alias, "LM358_1_3_1");
    children(child(unit, "unit_name")).push(SexpNode::Str("extra".to_owned()));
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol eeaaa6d0-0c8a-4106-9515-482a6ea7cab2 (U1) changed embedded unit name in \"LM358_1_3_1\""
        ]
    );
}

#[test]
fn a_secondary_alias_with_another_project_instance_requires_exact_names() {
    let mut before = fixture("secondary-base").tree();
    let mut after = fixture("secondary-c").tree();
    for sheet in [&mut before, &mut after] {
        let alias = placed_alias(sheet);
        let instances = child(alias, "instances");
        let mut other = child(instances, "project").clone();
        children(&mut other)[1] = SexpNode::Str("alternate".to_owned());
        let reference = child(child(&mut other, "path"), "reference");
        children(reference)[1] = SexpNode::Str("U2".to_owned());
        children(instances).push(other);
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol eeaaa6d0-0c8a-4106-9515-482a6ea7cab2 (U1) changed embedded unit name in \"LM358_1_3_1\""
        ]
    );
}

fn placed_alias(sheet: &mut SexpNode) -> &mut SexpNode {
    children(sheet)
        .iter_mut()
        .find(|symbol| {
            symbol.head() == Some("symbol") && symbol.find_str("lib_name") == Some("LM358_1")
        })
        .unwrap()
}

#[test]
fn an_alias_that_supplies_the_primary_definition_keeps_exact_names() {
    let mut before = fixture("secondary-base").tree();
    let mut after = fixture("secondary-c").tree();
    for sheet in [&mut before, &mut after] {
        let alias = placed_alias(sheet);
        children(child(alias, "uuid"))[1] =
            SexpNode::Str("01aaa6d0-0c8a-4106-9515-482a6ea7cab2".to_owned());
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol 01aaa6d0-0c8a-4106-9515-482a6ea7cab2 (U1) changed embedded unit name in \"LM358_1_3_1\""
        ]
    );
}

#[test]
fn a_noncanonical_alias_uuid_cannot_prove_primary_order() {
    let mut before = fixture("secondary-base").tree();
    let mut after = fixture("secondary-c").tree();
    let uuid = "urn:uuid:eeaaa6d0-0c8a-4106-9515-482a6ea7cab2";
    for sheet in [&mut before, &mut after] {
        children(child(placed_alias(sheet), "uuid"))[1] = SexpNode::Str(uuid.to_owned());
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [format!(
            "symbol {uuid} (U1) changed embedded unit name in \"LM358_1_3_1\""
        )]
    );
}

#[test]
fn a_duplicate_label_uuid_can_change_the_primary_symbol_order() {
    let mut before = fixture("secondary-base").tree();
    let mut after = fixture("secondary-c").tree();
    let alias_uuid = "cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb9";
    for sheet in [&mut before, &mut after] {
        children(child(placed_alias(sheet), "uuid"))[1] = SexpNode::Str(alias_uuid.to_owned());
        let records = children(sheet);
        let [primary, alias]: [_; 2] = records
            .iter()
            .enumerate()
            .filter_map(|(index, item)| (item.head() == Some("symbol")).then_some(index))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        records.swap(primary, alias);
        // The second label takes …b8 in KiCad. The alias's …b9 is parsed
        // next, so the primary's saved …b8 ends up after both.
        for label in records
            .iter_mut()
            .filter(|item| item.head() == Some("label"))
            .take(2)
        {
            children(child(label, "uuid"))[1] =
                SexpNode::Str("cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb7".to_owned());
        }
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [format!(
            "symbol {alias_uuid} (U1) changed embedded unit name in \"LM358_1_3_1\""
        )]
    );
}

#[test]
fn duplicate_cache_entries_keep_exact_pin_comparison() {
    let mut before = fixture("baseline").tree();
    let mut after = fixture("pin-unit-order").tree();
    let repeated = definition(&mut before).clone();
    for sheet in [&mut before, &mut after] {
        children(child(sheet, "lib_symbols")).insert(1, repeated.clone());
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol cfd52ef9-c5e5-42c8-8e6e-96fd2851ffb8 (U1) changed embedded pin records in \"LM358_3_1\""
        ]
    );
}

#[test]
fn a_cache_name_with_an_empty_nickname_keeps_exact_name_comparison() {
    let mut before = fixture("secondary-base").tree();
    let mut after = fixture("secondary-c").tree();
    let mut repeated = embedded_unit(child(&mut before, "lib_symbols"), "LM358_1").clone();
    children(&mut repeated)[1] = SexpNode::Str(":LM358_1".to_owned());
    for sheet in [&mut before, &mut after] {
        children(child(sheet, "lib_symbols")).insert(1, repeated.clone());
    }
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol eeaaa6d0-0c8a-4106-9515-482a6ea7cab2 (U1) changed embedded unit name in \"LM358_1_3_1\""
        ]
    );
}

#[test]
fn unused_alternate_on_the_selected_pin_is_not_an_export_input() {
    let before = fixture_tree(ALTERNATES);
    let mut after = before.clone();
    let pin = child(child(definition(&mut after), "symbol"), "pin");
    let unused = children(pin)
        .iter_mut()
        .find(|item| {
            item.head() == Some("alternate")
                && item.get(1).and_then(SexpNode::as_str) == Some("SWDIO")
        })
        .unwrap();
    children(unused)[2] = SexpNode::Atom("output".into());
    assert!(changed_metadata(&before, &after).is_empty());
}

#[test]
fn differently_cased_descriptions_share_saved_order() {
    let mut before = fixture_tree(METADATA);
    let text = |value: &str| SexpNode::Str(value.to_owned());
    let field = record(
        "property",
        vec![text("description"), text("Second description")],
    );
    let lib = children(definition(&mut before));
    let index = lib
        .iter()
        .position(|item| {
            item.head() == Some("property")
                && item.get(1).and_then(SexpNode::as_str) == Some("Description")
        })
        .unwrap();
    lib.insert(index + 1, field);
    let mut after = before.clone();
    children(definition(&mut after)).swap(index, index + 1);
    assert_eq!(
        changed_metadata(&before, &after),
        ["symbol f643c1b4-2c6d-4db5-a420-0da5148bd03d (U1) changed embedded Description"]
    );
}

#[test]
fn later_library_cache_block_supplies_exported_metadata() {
    let mut before = fixture_tree(METADATA);
    let block = child(&mut before, "lib_symbols").clone();
    children(&mut before).push(block);
    let mut after = before.clone();
    let duplicate = child(children(&mut after).last_mut().unwrap(), "symbol");
    let keyword = children(duplicate)
        .iter_mut()
        .find(|property| {
            property.head() == Some("property")
                && property.get(1).and_then(SexpNode::as_str) == Some("ki_keywords")
        })
        .unwrap();
    children(keyword)[2] = SexpNode::Str("later keyword".into());
    assert_eq!(
        changed_metadata(&before, &after),
        ["symbol f643c1b4-2c6d-4db5-a420-0da5148bd03d (U1) changed embedded ki_keywords"]
    );
}

fn literal_pin_selection(version: &str, name: &str) -> (SexpNode, SexpNode) {
    let mut before = fixture("mixed-version-legacy").tree();
    let text = |value: &str| SexpNode::Str(value.to_owned());
    children(child(&mut before, "version"))[1] = SexpNode::Atom(version.into());
    let passive = SexpNode::Atom("passive".into());
    let line = SexpNode::Atom("line".into());
    let lib = child(definition(&mut before), "symbol");
    let pin = child(lib, "pin");
    children(child(pin, "name"))[1] = text(name);
    children(pin).push(record("alternate", vec![text(name), passive, line]));
    let mut after = before.clone();
    children(child(child(&mut after, "symbol"), "pin")).push(record("alternate", vec![text(name)]));
    (before, after)
}

#[test]
fn legacy_base_tilde_does_not_hide_a_literal_selected_alternate() {
    let (before, after) = literal_pin_selection("20250114", "~");
    let expected = ["symbol 20488a8c-75cc-4c91-95c4-fcf1249fb618 (U1) changed pin 1 function"];
    assert_eq!(changed_metadata(&before, &after), expected);
    assert_eq!(changed_metadata(&after, &before), expected);
    let (before, after) = literal_pin_selection("20260306", "~");
    assert!(changed_metadata(&before, &after).is_empty());
    let (before, after) = literal_pin_selection("20250114", "P");
    assert!(changed_metadata(&before, &after).is_empty());
}

#[test]
fn legacy_overbar_does_not_hide_a_literal_selected_alternate() {
    let (before, after) = literal_pin_selection("20210605", "~P~");
    assert_eq!(
        changed_metadata(&before, &after),
        ["symbol 20488a8c-75cc-4c91-95c4-fcf1249fb618 (U1) changed pin 1 function"]
    );
}

#[test]
fn a_space_in_a_base_pin_name_does_not_hide_a_literal_alternate() {
    let (before, after) = literal_pin_selection("20260306", "P Q");
    assert_eq!(
        changed_metadata(&before, &after),
        ["symbol 20488a8c-75cc-4c91-95c4-fcf1249fb618 (U1) changed pin 1 function"]
    );
}

fn two_body_style_tree() -> SexpNode {
    let mut before = fixture_tree(ALTERNATES);
    let text = |value: &str| SexpNode::Str(value.to_owned());
    let atom = |value: &str| SexpNode::Atom(value.to_owned());
    let lib = definition(&mut before);
    let unit = child(lib, "symbol");
    let mut style2 = unit.clone();
    children(unit)[1] = text("Conn_ARM_SWD_TagConnect_TC2030_1_1");
    let nodes = children(&mut style2);
    nodes[1] = text("Conn_ARM_SWD_TagConnect_TC2030_1_2");
    let pins: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, node)| (node.head() == Some("pin")).then_some(i))
        .collect();
    // Keep each pin's geometry and number, but reverse the saved order.
    nodes.swap(pins[0], pins[1]);
    // Make the effective electrical types match the old ordinal, not the number.
    let placed_selection = text("ALT");
    for (body, types) in [
        (unit, ["input", "output"]),
        (&mut style2, ["input", "output"]),
    ] {
        let pins = children(body)
            .iter_mut()
            .filter(|node| node.head() == Some("pin"));
        for (pin, kind) in pins.zip(types) {
            children(pin).push(record(
                "alternate",
                vec![placed_selection.clone(), atom(kind), atom("line")],
            ));
        }
    }
    children(lib).push(style2);
    for pin in children(child(&mut before, "symbol"))
        .iter_mut()
        .filter(|item| item.head() == Some("pin"))
    {
        children(pin).retain(|item| item.head() != Some("alternate"));
        children(pin).push(record("alternate", vec![placed_selection.clone()]));
    }
    before
}

#[test]
fn body_style_pin_exports_follow_pin_numbers_not_pin_order() {
    let before = two_body_style_tree();
    let mut after = before.clone();
    children(child(child(&mut after, "symbol"), "body_style"))[1] = SexpNode::Atom("2".into());
    assert_eq!(
        changed_metadata(&before, &after),
        [
            "symbol b31f35cd-86f4-4dec-85c9-71ff2471b2af (U2) changed pin 2 electrical type",
            "symbol b31f35cd-86f4-4dec-85c9-71ff2471b2af (U2) changed pin 6 electrical type",
        ]
    );
}

#[test]
fn later_convert_setter_selects_the_body_style_for_pin_exports() {
    let mut before = two_body_style_tree();
    children(child(&mut before, "symbol"))
        .push(record("convert", vec![SexpNode::Atom("2".into())]));
    let mut after = before.clone();
    let lib = definition(&mut after);
    let style = children(lib)
        .iter_mut()
        .find(|unit| {
            unit.head() == Some("symbol")
                && unit
                    .get(1)
                    .and_then(SexpNode::as_str)
                    .is_some_and(|key| key.ends_with("_1_2"))
        })
        .unwrap();
    let pin = child(style, "pin");
    assert_eq!(pin.find_str("number"), Some("6"));
    let alternate = children(pin).last_mut().unwrap();
    assert_eq!(alternate.head(), Some("alternate"));
    assert_eq!(alternate.get(1).and_then(SexpNode::as_str), Some("ALT"));
    children(alternate)[2] = SexpNode::Atom("passive".into());
    assert_eq!(
        changed_metadata(&before, &after),
        ["symbol b31f35cd-86f4-4dec-85c9-71ff2471b2af (U2) changed pin 6 electrical type"]
    );
}

#[test]
fn zero_body_style_includes_selected_pins_from_other_styles() {
    let mut before = two_body_style_tree();
    children(child(child(&mut before, "symbol"), "body_style"))[1] = SexpNode::Atom("0".into());
    // Leave pin 6 declared only in style 2, so it has no competing definition.
    let style1 = child(definition(&mut before), "symbol");
    children(style1).retain(|pin| pin.find_str("number") != Some("6"));
    let mut after = before.clone();
    let style2 = children(definition(&mut after)).last_mut().unwrap();
    let pin = child(style2, "pin");
    assert_eq!(pin.find_str("number"), Some("6"));
    let alternate = children(pin).last_mut().unwrap();
    assert_eq!(alternate.get(1).and_then(SexpNode::as_str), Some("ALT"));
    children(alternate)[2] = SexpNode::Atom("passive".into());
    assert_eq!(
        changed_metadata(&before, &after),
        ["symbol b31f35cd-86f4-4dec-85c9-71ff2471b2af (U2) changed pin 6 electrical type"]
    );
}

#[tokio::test]
async fn drawing_and_pin_text_keep_metadata_comparable() {
    let handler = handler().await;
    let before = fixture("baseline");
    for candidate in ["drawing", "pin-text-style"] {
        let result = compare(&handler, &before, &fixture(candidate), &[]).await;
        assert_eq!(result["reasons"], json!([]), "{candidate}: {result}");
        assert_ne!(result["verdict"], "blocked", "{candidate}: {result}");
    }
}

#[test]
fn cleanup_gate_does_not_adopt_the_layout_export_guard() {
    let before = fixture("baseline").tree();
    let after = fixture("unit-name").tree();
    assert!(super::super::cleanup_gate(&before, &after, &[]).is_empty());
}

#[tokio::test]
async fn different_schematic_formats_cannot_certify_equal_embedded_metadata() {
    let baseline = fixture("mixed-version-legacy");
    let candidate = fixture("mixed-version-modern");
    let result = compare(&handler().await, &baseline, &candidate, &[]).await;
    assert_eq!(
        result["reasons"],
        json!([
            "cannot compare embedded symbol metadata across schematic format versions (baseline 20250114, candidate 20260306)"
        ]),
        "{result}"
    );
    assert_verdict(&result, "blocked");
}

#[tokio::test]
async fn schematic_format_refusal_is_reported_once_for_multiple_symbols() {
    let baseline = Sheet::input("block_placement_kicad10/opamp_stage/opamp_stage.kicad_sch");
    assert!(baseline.tree().find_all("symbol").len() > 1);
    let candidate = baseline.fork();
    // Isolate the diagnostic count. The native pair above tests pin-name semantics.
    let saved = String::from_utf8(baseline.bytes()).unwrap();
    let edited = saved.replacen("(version 20260306)", "(version 20260305)", 1);
    assert_ne!(saved, edited);
    std::fs::write(&candidate.path, edited).unwrap();
    let result = compare(&handler().await, &baseline, &candidate, &[]).await;
    assert_eq!(
        result["reasons"],
        json!([
            "cannot compare embedded symbol metadata across schematic format versions (baseline 20260306, candidate 20260305)"
        ]),
        "{result}"
    );
    assert_verdict(&result, "blocked");
}
