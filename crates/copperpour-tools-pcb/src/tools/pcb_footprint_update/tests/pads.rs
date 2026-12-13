use super::*;

fn issue_254_capture(reference: &str) -> kiapi::board::types::FootprintInstance {
    let (_, bytes) = ISSUE_254_CAPTURES
        .iter()
        .find(|(capture, _)| *capture == reference)
        .unwrap();
    kiapi::board::types::FootprintInstance::decode(*bytes).unwrap()
}

/// KiCad's report of `reference` and the update its library builds.
fn issue_254_refresh(
    reference: &str,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
) {
    refresh_from_library(issue_254_capture(reference), &ISSUE_254_LIBRARIES)
}

/// KiCad's own report of H2 (#254): the stock mounting hole with its
/// position-file and BOM exclusions cleared on the board, here also
/// marked DNP and "not in schematic". A refresh keeps all of them by
/// default. `reset_fabrication_attributes` gives it the library's
/// exclusions and mounting type again, and still keeps DNP and "not in
/// schematic", which the schematic owns.
#[test]
fn a_refresh_keeps_kicads_placed_attributes_unless_they_are_reset() {
    let mut current = issue_254_capture("H2");
    let attributes = current.attributes.as_mut().unwrap();
    assert!(!attributes.exclude_from_position_files);
    assert!(!attributes.exclude_from_bill_of_materials);
    attributes.do_not_populate = true;
    attributes.not_in_schematic = true;

    let (_, kept) = refresh_with(current.clone(), &ISSUE_254_LIBRARIES, Resets::default());
    assert_eq!(kept.attributes, current.attributes);
    assert_eq!(changed_domains(&current, &kept).unwrap(), BTreeSet::new());

    let (_, reset) = refresh_with(current.clone(), &ISSUE_254_LIBRARIES, FABRICATION);
    let attributes = reset.attributes.as_ref().unwrap();
    assert!(attributes.exclude_from_position_files);
    assert!(attributes.exclude_from_bill_of_materials);
    assert!(attributes.do_not_populate);
    assert!(attributes.not_in_schematic);
    assert_eq!(
        changed_domains(&current, &reset).unwrap(),
        BTreeSet::from([ChangedDomain::Attributes])
    );
}

/// KiCad's own report of J1 (#254), as the library ships it, with its
/// `KiLib_Generator` property changed on the board. A refresh keeps that
/// text and plans nothing, as KiCad's update dialog does by default;
/// `reset_text_content` takes the library's again.
#[test]
fn a_refresh_keeps_a_placed_property_text_unless_the_content_is_reset() {
    const NAME: &str = "KiLib_Generator";
    const PLACED: &str = "edited on the board";
    let shipped = issue_254_capture("J1");
    let text_of = |instance: &kiapi::board::types::FootprintInstance| {
        decoded_custom_fields(instance)
            .iter()
            .find(|field| field.name == NAME)
            .map(|field| field_text_value(field).to_string())
            .unwrap()
    };
    let library_text = text_of(&shipped);
    assert_eq!(library_text, "connector/pin_header_socket");
    let mut current = shipped.clone();
    let item = current
        .definition
        .as_mut()
        .unwrap()
        .items
        .iter_mut()
        .find(|item| {
            item.type_url.ends_with("kiapi.board.types.Field")
                && kiapi::board::types::Field::decode(item.value.as_slice())
                    .unwrap()
                    .name
                    == NAME
        })
        .unwrap();
    let mut field = Some(kiapi::board::types::Field::decode(item.value.as_slice()).unwrap());
    apply_field_value(&mut field, Some(PLACED));
    *item = builders::pack_any(&field.unwrap(), "kiapi.board.types.Field");

    let (_, kept) = refresh_with(current.clone(), &ISSUE_254_LIBRARIES, Resets::default());
    assert_eq!(text_of(&kept), PLACED);
    assert_eq!(changed_domains(&current, &kept).unwrap(), BTreeSet::new());

    let (_, reset) = refresh_with(current.clone(), &ISSUE_254_LIBRARIES, CONTENT);
    assert_eq!(text_of(&reset), library_text);
    assert_eq!(
        changed_domains(&current, &reset).unwrap(),
        BTreeSet::from([ChangedDomain::Metadata])
    );
}

/// `instance` with `edit` applied to the first graphic shape it changes;
/// `edit` returns whether it changed one.
fn with_first_shape_edited(
    instance: &kiapi::board::types::FootprintInstance,
    edit: impl Fn(&mut kiapi::common::types::graphic_shape::Geometry) -> bool,
) -> kiapi::board::types::FootprintInstance {
    let mut instance = instance.clone();
    let edited = instance
        .definition
        .as_mut()
        .unwrap()
        .items
        .iter_mut()
        .filter(|item| item.type_url.ends_with("BoardGraphicShape"))
        .any(|item| {
            let mut shape =
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap();
            let Some(geometry) = shape
                .shape
                .as_mut()
                .and_then(|shape| shape.geometry.as_mut())
            else {
                return false;
            };
            if !edit(geometry) {
                return false;
            }
            item.value = shape.encode_to_vec();
            true
        });
    assert!(edited, "no shape to edit");
    instance
}

/// `instance`'s pads as pad number -> (net name, symbol pin), sorted.
fn pad_pins(
    instance: &kiapi::board::types::FootprintInstance,
) -> BTreeMap<String, (String, Option<kiapi::board::types::SymbolPinInfo>)> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| {
            let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            let net = pad.net.map(|net| net.name).unwrap_or_default();
            (pad.number, (net, pad.symbol_pin))
        })
        .collect()
}

/// Synthetic on KiCad's own J1 (#254): the schematic pin each pad belongs
/// to, as Update PCB from Schematic writes it, is not in the library. The
/// update carries it by pad number, as KiCad's footprint exchange does, so
/// a refresh does not empty the pin functions `PAD::Deserialize` reads.
#[test]
fn a_refresh_keeps_each_pads_schematic_pin() {
    let pin = |name: &str, kind: kiapi::common::types::ElectricalPinType| {
        kiapi::board::types::SymbolPinInfo {
            name: name.to_string(),
            r#type: kind as i32,
            no_connect: false,
        }
    };
    let pins = BTreeMap::from([
        (
            "1".to_string(),
            pin(
                "SDA",
                kiapi::common::types::ElectricalPinType::EptBidirectional,
            ),
        ),
        (
            "2".to_string(),
            pin(
                "GND",
                kiapi::common::types::ElectricalPinType::EptPowerInput,
            ),
        ),
    ]);
    let mut current = issue_254_capture("J1");
    for item in &mut current.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            pad.symbol_pin = pins.get(&pad.number).cloned();
            item.value = pad.encode_to_vec();
        }
    }
    let id = current.definition.as_ref().unwrap().id.clone().unwrap();
    let (_, _, source) = ISSUE_254_LIBRARIES
        .into_iter()
        .find(|(nickname, entry, _)| *nickname == id.library_nickname && *entry == id.entry_name)
        .unwrap();
    let library = parse_library_footprint(
        &format!("{}:{}", id.library_nickname, id.entry_name),
        source,
    )
    .unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();

    let (before, after) = (pad_pins(&current), pad_pins(&updated));
    assert_eq!(after.len(), 20);
    assert_eq!(after, before, "nets and pins by pad number");
    assert_eq!(after["1"].1, pins.get("1").cloned());
    assert_eq!(after["3"].1, None, "a pad without a pin stays without one");
}

/// KiCad 10.0.8's own report of two stock footprints whose pads carry
/// schematic pins, and their stock library files
/// (`pin_functions_ipc.README.md`).
const PIN_FUNCTION_CAPTURES: [(&[u8], &str, &str, &str); 2] = [
        (
            include_bytes!("../../../../../copperpour-core/tests/fixtures/pin_functions_j1.ipc.bin"),
            "Connector_PinHeader_2.54mm",
            "PinHeader_1x03_P2.54mm_Vertical",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/pin_functions_pinheader_1x03_p2.54mm_vertical_kicad10.kicad_mod"
            ),
        ),
        (
            include_bytes!("../../../../../copperpour-core/tests/fixtures/pin_functions_j2.ipc.bin"),
            "Connector_JST",
            "JST_SH_SM02B-SRSS-TB_1x02-1MP_P1.00mm_Horizontal",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/pin_functions_jst_sh_sm02b-srss-tb_1x02-1mp_p1.00mm_horizontal_kicad10.kicad_mod"
            ),
        ),
    ];

/// A capture as KiCad reported it, and the update its library builds.
fn pin_functions_refresh(
    index: usize,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
) {
    let (bytes, nickname, entry, source) = PIN_FUNCTION_CAPTURES[index];
    let current = kiapi::board::types::FootprintInstance::decode(bytes).unwrap();
    let id = current.definition.as_ref().unwrap().id.clone().unwrap();
    assert_eq!(
        (id.library_nickname.as_str(), id.entry_name.as_str()),
        (nickname, entry)
    );
    let library = parse_library_footprint(&format!("{nickname}:{entry}"), source).unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    (current, updated)
}

/// `instance`'s pads in order as (number, net name, pin name, pin type,
/// no-connect), `None` for a pad without a schematic pin.
#[allow(clippy::type_complexity)]
fn pad_pin_list(
    instance: &kiapi::board::types::FootprintInstance,
) -> Vec<(String, String, Option<(String, ElectricalPinType, bool)>)> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| {
            let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            let net = pad.net.map(|net| net.name).unwrap_or_default();
            let pin = pad.symbol_pin.map(|pin| {
                let kind = ElectricalPinType::try_from(pin.r#type).unwrap();
                (pin.name, kind, pin.no_connect)
            });
            (pad.number, net, pin)
        })
        .collect()
}

fn pin(
    name: &str,
    kind: ElectricalPinType,
    no_connect: bool,
) -> Option<(String, ElectricalPinType, bool)> {
    Some((name.to_string(), kind, no_connect))
}

/// KiCad's own J1, a stock 1x03 header with the pins `A_1`, `C_2`, `B_3`
/// (all passive): KiCad reports each pad's pin in `symbol_pin`, and a
/// refresh sends every one of them back unchanged, with the nets.
#[test]
fn a_refresh_keeps_kicads_own_pin_functions() {
    let (current, updated) = pin_functions_refresh(0);
    let expected = vec![
        (
            "1".to_string(),
            "SIG_A".to_string(),
            pin("A_1", ElectricalPinType::EptPassive, false),
        ),
        (
            "2".to_string(),
            "SIG_C".to_string(),
            pin("C_2", ElectricalPinType::EptPassive, false),
        ),
        (
            "3".to_string(),
            "SIG_B".to_string(),
            pin("B_3", ElectricalPinType::EptPassive, false),
        ),
    ];
    assert_eq!(pad_pin_list(&current), expected, "as KiCad reported J1");
    assert_eq!(pad_pin_list(&updated), expected, "as the refresh sends J1");
}

/// KiCad's own J2, a stock JST SH with two `MP` pads: an unconnected
/// pin (`passive+no_connect` in the board file) reaches the refresh as
/// `no_connect` and keeps it. The two `MP` pads were given different pins
/// by hand; the refresh carries pins by pad number, so the first `MP`
/// pad's pin goes to both. (KiCad's exchange pairs them by position too,
/// so there each would keep its own; Update PCB gives both the same.)
#[test]
fn a_refresh_keeps_a_no_connect_and_carries_a_shared_numbers_first_pin() {
    let (current, updated) = pin_functions_refresh(1);
    let passive = ElectricalPinType::EptPassive;
    let sda = pin("SDA", ElectricalPinType::EptBidirectional, false);
    assert_eq!(
        pad_pin_list(&current),
        vec![
            ("1".to_string(), "SDA".to_string(), sda.clone()),
            ("2".to_string(), String::new(), pin("NC", passive, true)),
            (
                "MP".to_string(),
                "SHIELD".to_string(),
                pin("SHIELD_A", passive, false)
            ),
            (
                "MP".to_string(),
                "SHIELD".to_string(),
                pin("SHIELD_B", passive, false)
            ),
        ],
        "as KiCad reported J2"
    );
    assert_eq!(
        pad_pin_list(&updated),
        vec![
            ("1".to_string(), "SDA".to_string(), sda),
            ("2".to_string(), String::new(), pin("NC", passive, true)),
            (
                "MP".to_string(),
                "SHIELD".to_string(),
                pin("SHIELD_A", passive, false)
            ),
            (
                "MP".to_string(),
                "SHIELD".to_string(),
                pin("SHIELD_A", passive, false)
            ),
        ],
        "as the refresh sends J2"
    );
}

/// H1's circles as KiCad reported them are the library build's to the
/// nanometre, so H1 plans no graphics change.
#[test]
fn h1_circles_match_their_library_exactly() {
    let (current, updated) = issue_254_refresh("H1");
    let expected = [
        [54_000_000, 54_000_000, 57_200_000, 54_000_000],
        [54_000_000, 54_000_000, 57_450_000, 54_000_000],
    ];
    assert_eq!(circle_points(&current), expected);
    assert_eq!(circle_points(&updated), expected);
    assert!(!graphics_changed(&current, &updated));
}

/// Synthetic: KiCad's H1 with one circle's radius point moved 1 nm in
/// code, drift a board copy can hold (#254). KiCad's DRC compares graphic
/// points within 10 nm (`TEST_PT`) and would accept it; the refresh
/// compares exactly, so it plans the graphics change that corrects it.
#[test]
fn a_circle_radius_point_1_nm_off_does_not_match() {
    let (current, updated) = issue_254_refresh("H1");
    let drifted = with_first_shape_edited(&current, |geometry| match geometry {
        kiapi::common::types::graphic_shape::Geometry::Circle(circle) => {
            circle.radius_point.as_mut().unwrap().x_nm -= 1;
            true
        }
        _ => false,
    });
    assert!(graphics_changed(&drifted, &updated));
}

/// No point has a tolerance: J2's graphics as KiCad reported them match
/// the library build, and one line end moved 1 nm does not.
#[test]
fn a_non_circle_point_1_nm_off_does_not_match() {
    let (current, updated) = issue_254_refresh("J2");
    assert!(!graphics_changed(&current, &updated));
    let moved = with_first_shape_edited(&current, |geometry| match geometry {
        kiapi::common::types::graphic_shape::Geometry::Segment(segment) => {
            segment.end.as_mut().unwrap().x_nm += 1;
            true
        }
        _ => false,
    });
    assert!(graphics_changed(&moved, &updated));
}

/// Whether `definition`'s pads, as KiCad reported them, compare equal to
/// the same pads with `edit` applied to each copper layer of `shape`.
fn pads_match_after(
    definition: &kiapi::board::types::Footprint,
    shape: kiapi::board::types::PadStackShape,
    edit: impl Fn(&mut kiapi::board::types::PadStackLayer),
) -> bool {
    let mut edited = definition.clone();
    let mut layers = 0;
    for item in &mut edited.items {
        if !item.type_url.ends_with("kiapi.board.types.Pad") {
            continue;
        }
        let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
        for layer in &mut pad.pad_stack.as_mut().unwrap().copper_layers {
            if layer.shape() == shape {
                edit(layer);
                layers += 1;
            }
        }
        item.value = pad.encode_to_vec();
    }
    assert!(layers > 0, "no {shape:?} pad");
    normalized_items(definition, "Pad").unwrap() == normalized_items(&edited, "Pad").unwrap()
}

/// KiCad reports its default rounding, 0.25, on J1's circular pads and
/// its rectangular pin 1, where the builder leaves 0 (#254).
#[test]
fn a_pad_differing_only_in_a_rounding_its_shape_does_not_use_matches() {
    let j1 = issue_254_capture("J1").definition.unwrap();
    for shape in [
        kiapi::board::types::PadStackShape::PssCircle,
        kiapi::board::types::PadStackShape::PssRectangle,
    ] {
        assert!(
            pads_match_after(&j1, shape, |layer| {
                assert_eq!(layer.corner_rounding_ratio, 0.25);
                layer.corner_rounding_ratio = 0.0;
            }),
            "{shape:?}"
        );
    }
}

/// KiCad 10.0.6's rounded-rectangle `C_0603_1608Metric` pads: none of
/// #254's stock footprints has one.
#[test]
fn a_rounded_rectangle_pad_whose_rounding_differs_does_not_match() {
    let c_0603 = c_0603_capture("loaded_front_0").definition.unwrap();
    assert!(!pads_match_after(
        &c_0603,
        kiapi::board::types::PadStackShape::PssRoundrect,
        |layer| layer.corner_rounding_ratio += 0.05
    ));
}

/// An SMD pad is sent with the drill KiCad reports for it, front or back: a
/// zero-size circle from F.Cu to B.Cu. `PAD::Deserialize` takes the pad's
/// layer from the drill's start layer, and the builder used to send no drill,
/// so KiCad gave the pad UNDEFINED_LAYER and its GUI DRC crashed (#1129). The
/// `refreshed_` captures are KiCad's read-back of those pads: their drill
/// layers are BL_UNDEFINED.
#[test]
fn smd_pads_are_sent_with_the_drill_kicad_reports() {
    use kiapi::board::types::BoardLayer;

    const C_0603: &str = include_str!(
        "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
    );
    let library = [("Capacitor_SMD", "C_0603_1608Metric", C_0603)];
    for capture in ["loaded_front_0", "loaded_front_180", "loaded_back_90"] {
        let (current, built) = refresh_from_library(c_0603_capture(capture), &library);
        let kicads = decoded_pads(&current);
        let sent = decoded_pads(&built);
        assert_eq!(sent.len(), 2, "{capture}");
        for pad in &sent {
            let kicad = kicads.iter().find(|k| k.number == pad.number).unwrap();
            let drill = |pad: &kiapi::board::types::Pad| pad.pad_stack.as_ref().unwrap().drill;
            assert_eq!(drill(pad), drill(kicad), "{capture} pad {}", pad.number);
            assert_eq!(
                drill(pad).unwrap().start_layer,
                BoardLayer::BlFCu as i32,
                "{capture} pad {}",
                pad.number
            );
        }
    }
    let read_back = decoded_pads(&c_0603_capture("refreshed_back_90"));
    let drill = read_back[0].pad_stack.as_ref().unwrap().drill.unwrap();
    assert_eq!(
        (drill.start_layer, drill.end_layer),
        (
            BoardLayer::BlUndefined as i32,
            BoardLayer::BlUndefined as i32
        )
    );
}
