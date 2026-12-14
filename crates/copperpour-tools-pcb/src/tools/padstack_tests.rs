//! #1047: front/inner/back pad stacks through placement and the library
//! refresh, against KiCad 10.0.8's own placement of the same footprint
//! (`padstacks_ipc.README.md`).

use super::apply::{build_updated_instance, Resets};
use super::library_footprint::parse_library_footprint;
use super::normalize::normalized_items;
use super::plan::ChangedDomain;
use crate::tools::pcb_components::PreparedFootprintPlacement;
use copperpour_ipc::proto::kiapi;
use copperpour_sexp::layers::CopperStack;
use prost::Message;
use std::collections::{BTreeMap, BTreeSet};

/// The stock 3-pin header with three front/inner/back pads, saved by KiCad.
const SOURCE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/padstacks_kicad10.kicad_mod");
const LIBRARY_ID: &str = "padstacks:PinHeader_1x03_P2.54mm_Vertical";

/// KiCad's report of the footprint it placed from [`SOURCE`] on a 4-layer
/// board: J1 and J2 on the front, J3 and J4 flipped to the back.
const CAPTURES: [(&str, &[u8]); 4] = [
    (
        "J1",
        include_bytes!("../../../copperpour-core/tests/fixtures/padstacks_front_0_ipc.bin"),
    ),
    (
        "J2",
        include_bytes!("../../../copperpour-core/tests/fixtures/padstacks_front_90_ipc.bin"),
    ),
    (
        "J3",
        include_bytes!("../../../copperpour-core/tests/fixtures/padstacks_back_0_ipc.bin"),
    ),
    (
        "J4",
        include_bytes!("../../../copperpour-core/tests/fixtures/padstacks_back_90_ipc.bin"),
    ),
];

fn decode(capture: &[u8]) -> kiapi::board::types::FootprintInstance {
    kiapi::board::types::FootprintInstance::decode(capture).unwrap()
}

/// The refresh of KiCad's placed footprint `capture` from `source`: the
/// update it builds, the domains it plans and whether it reads the pads back.
fn refresh(
    capture: &[u8],
    source: &str,
) -> anyhow::Result<(
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
    bool,
)> {
    let library = parse_library_footprint(LIBRARY_ID, source)?;
    let prepared = build_updated_instance(
        &decode(capture),
        &library,
        CopperStack::new(4).unwrap(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )?;
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    Ok((
        updated,
        prepared.changed_domains,
        prepared.expected_pads.is_some(),
    ))
}

fn pads(footprint: &kiapi::board::types::FootprintInstance) -> Vec<kiapi::board::types::Pad> {
    footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
        .collect()
}

/// `source` without its `(padstack …)` blocks.
fn without_padstacks(source: &str) -> String {
    let mut out = source.to_string();
    while let Some(start) = out.find("(padstack") {
        let mut depth = 0;
        let end = out[start..]
            .char_indices()
            .find_map(|(offset, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(start + offset + 1)
            })
            .unwrap();
        out.replace_range(start..end, "");
    }
    out
}

/// A footprint KiCad placed from its library, with front/inner/back pads,
/// plans no change, on the front and flipped to the back, at 0° and 90°.
/// The update holds KiCad's own pads: on the back, each layer mirrored, the
/// front's and the back's copper swapped, and pad 2 without the clearance
/// and zone settings its front copper took to the back.
#[test]
fn kicad_placed_padstacks_match_their_library() {
    for (reference, capture) in CAPTURES {
        let (updated, changed, reads_pads_back) = refresh(capture, SOURCE).unwrap();
        assert!(changed.is_empty(), "{reference}: {changed:?}");
        assert!(reads_pads_back, "{reference}");
        assert_eq!(
            normalized_items(updated.definition.as_ref().unwrap(), "Pad").unwrap(),
            normalized_items(decode(capture).definition.as_ref().unwrap(), "Pad").unwrap(),
            "{reference}"
        );
        for pad in pads(&updated) {
            let stack = pad.pad_stack.unwrap();
            assert_eq!(
                stack.r#type,
                kiapi::board::types::PadStackType::PstFrontInnerBack as i32,
                "{reference} pad {}",
                pad.number
            );
            assert_eq!(
                stack.copper_layers.len(),
                3,
                "{reference} pad {}",
                pad.number
            );
        }
    }
    // What the flip moves, as KiCad reports it: J3's pad 1 has the back's
    // rounded square, mirrored, on its front.
    let j3 = pads(&decode(CAPTURES[2].1));
    let front = &j3[0].pad_stack.as_ref().unwrap().copper_layers[0];
    assert_eq!(
        front.shape,
        kiapi::board::types::PadStackShape::PssRoundrect as i32
    );
    assert_eq!(front.offset.unwrap().y_nm, -200_000);
    assert_eq!(j3[1].copper_clearance_override, None);
}

/// Placement builds the front footprints as KiCad placed them.
#[test]
fn placement_carries_padstacks_as_kicad_places_them() {
    for (reference, capture) in &CAPTURES[..2] {
        let kicad = decode(capture);
        let position = kicad.position.unwrap();
        let (x, y) = (
            copperpour_ipc::builders::nm_to_mm(position.x_nm),
            copperpour_ipc::builders::nm_to_mm(position.y_nm),
        );
        let rotation = kicad.orientation.unwrap().value_degrees;
        let prepared = PreparedFootprintPlacement::from_library(
            SOURCE, LIBRARY_ID, reference, None, x, y, rotation, "F.Cu", None,
        )
        .unwrap();
        assert_eq!(
            prepared.not_carried(None),
            Vec::<String>::new(),
            "{reference}"
        );
        let item = prepared
            .ipc_item(
                LIBRARY_ID,
                reference,
                x,
                y,
                crate::tools::library_footprint::CarriedByKiCad::ALL,
            )
            .unwrap();
        let built = decode(&item.value);
        assert_eq!(
            normalized_items(built.definition.as_ref().unwrap(), "Pad").unwrap(),
            normalized_items(kicad.definition.as_ref().unwrap(), "Pad").unwrap(),
            "{reference}"
        );
    }
}

/// A changed inner or back layer, or a pad stack the library dropped, plans
/// `pads`, and the update is read back.
#[test]
fn a_changed_padstack_plans_pads() {
    assert_eq!(SOURCE.matches("(size 1.2 1.2)").count(), 1);
    let inner = SOURCE.replace("(size 1.2 1.2)", "(size 1.1 1.1)");
    assert_eq!(SOURCE.matches("(offset 0 0.2)").count(), 1);
    let back = SOURCE.replace("(offset 0 0.2)", "(offset 0 0.3)");
    for (reference, capture) in CAPTURES {
        for changed_source in [&inner, &back] {
            let (_, changed, _) = refresh(capture, changed_source).unwrap();
            assert_eq!(
                changed,
                BTreeSet::from([ChangedDomain::Pads]),
                "{reference}"
            );
        }
    }

    // Without pad stacks and pad 2's clearance, the library pads carry no
    // metadata: the readback is for the pad stacks the board loses.
    let normal = without_padstacks(SOURCE).replace("(clearance 0.25)", "");
    assert!(!normal.contains("padstack"));
    let (updated, changed, reads_pads_back) = refresh(CAPTURES[0].1, &normal).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
    assert!(reads_pads_back);
    assert!(pads(&updated).iter().all(|pad| {
        pad.pad_stack.as_ref().unwrap().r#type
            == kiapi::board::types::PadStackType::PstNormal as i32
    }));

    // The pad stack alone asks for the readback: J1 with every layer a plain
    // circle without offset or clearance, which would not ask for it.
    let mut plain = decode(CAPTURES[0].1);
    for item in &mut plain.definition.as_mut().unwrap().items {
        if !item.type_url.ends_with("kiapi.board.types.Pad") {
            continue;
        }
        let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
        pad.copper_clearance_override = None;
        for layer in &mut pad.pad_stack.as_mut().unwrap().copper_layers {
            layer.shape = kiapi::board::types::PadStackShape::PssCircle as i32;
            layer.offset = Some(Default::default());
            layer.trapezoid_delta = None;
            layer.chamfered_corners = None;
        }
        *item = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
    }
    let (_, _, reads_pads_back) = refresh(&plain.encode_to_vec(), &normal).unwrap();
    assert!(reads_pads_back);
}

/// A `thermal_bridge_angle` in a pad stack layer changes nothing: KiCad
/// applies it to the front copper and then overwrites that with the pad's
/// own angle or its shape's default (`parsePAD`). Pad 1's front is a
/// rectangle, whose default is 90°.
#[test]
fn a_padstack_layer_angle_is_overwritten_as_kicad_overwrites_it() {
    let angled = SOURCE.replace("(offset 0 0.2)", "(offset 0 0.2) (thermal_bridge_angle 45)");
    for (reference, capture) in CAPTURES {
        let (_, changed, _) = refresh(capture, &angled).unwrap();
        assert!(changed.is_empty(), "{reference}: {changed:?}");
    }
}

/// What a pad stack cannot carry is refused by the refresh and left out of
/// placement, with the reason: the custom mode, a layer's own clearance or
/// zone settings, and custom-shaped copper.
#[test]
fn what_a_padstack_cannot_carry_is_refused() {
    let custom_mode =
        include_str!("../../../copperpour-core/tests/fixtures/padstacks_custom_kicad10.kicad_mod");
    let layer_clearance = SOURCE.replace("(size 1.2 1.2)", "(size 1.2 1.2) (clearance 0.2)");
    let layer_zone = SOURCE.replace("(size 1.2 1.2)", "(size 1.2 1.2) (zone_connect 2)");
    let custom_layer = SOURCE
        .replacen("(shape circle)", "(shape custom)", 1)
        .replace(
            "(size 1.2 1.2)",
            "(size 1.2 1.2) (options (anchor circle)) \
         (primitives (gr_circle (center 0 0) (end 0.7 0) (width 0) (fill yes)))",
        );
    assert_eq!(SOURCE.matches("(pad \"1\" thru_hole rect").count(), 1);
    let custom_front = SOURCE
        .replace("(pad \"1\" thru_hole rect", "(pad \"1\" thru_hole custom")
        .replacen(
            "(remove_unused_layers no)",
            "(remove_unused_layers no) (options (anchor rect)) \
             (primitives (gr_circle (center 0 0) (end 0.9 0) (width 0) (fill yes)))",
            1,
        );
    for (source, reason) in [
        (custom_mode, "pad stack mode 'custom'"),
        (custom_front.as_str(), "a custom pad with a pad stack"),
        (
            layer_clearance.as_str(),
            "pad stack layer clause 'clearance'",
        ),
        (layer_zone.as_str(), "pad stack layer clause 'zone_connect'"),
        (custom_layer.as_str(), "a custom-shaped pad stack layer"),
    ] {
        let refused = refresh(CAPTURES[0].1, source).unwrap_err().to_string();
        assert_eq!(
            refused,
            format!("{reason} is not supported by typed library refresh")
        );
        let root = copperpour_sexp::parse_sexp(source).unwrap();
        // KiCad writes a custom-mode stack with an entry, and here a zone
        // connection, for every copper layer, so that one lists more.
        let left_out = crate::tools::library_footprint::unsupported_features(&root).unwrap();
        assert_eq!(
            left_out.first(),
            Some(&format!("{reason} is not carried by typed placement"))
        );
    }
}

/// A trapezoid layer without `rect_delta` has a zero delta, which KiCad's API
/// always reports for a trapezoid (`PADSTACK::Serialize`), as for the pad's
/// own shape.
#[test]
fn a_trapezoid_layer_without_a_delta_holds_a_zero_delta() {
    assert_eq!(SOURCE.matches("(rect_delta 0.3 0)").count(), 1);
    let library =
        parse_library_footprint(LIBRARY_ID, &SOURCE.replace("(rect_delta 0.3 0)", "")).unwrap();
    let layers = library.pads[2].metadata.front_inner_back.as_ref().unwrap();
    assert_eq!(
        layers.back.shape,
        kiapi::board::types::PadStackShape::PssTrapezoid as i32
    );
    assert_eq!(layers.back.trapezoid_delta, Some(Default::default()));
    assert_eq!(layers.inner.trapezoid_delta, None);
}

/// A flipped footprint mirrors each pad stack layer's trapezoid delta across
/// the pad's X axis, as `PAD::Flip` (`pcbnew/pad.cpp`) mirrors
/// `TrapezoidDeltaSize` on every layer. The fixture's only layer delta is on
/// X, which the flip keeps, so pad 3's back gets a Y delta here.
#[test]
fn a_flipped_padstack_mirrors_a_layer_trapezoid_delta() {
    let source = SOURCE.replace("(rect_delta 0.3 0)", "(rect_delta 0 0.3)");
    assert_ne!(source, SOURCE);
    let library = parse_library_footprint(LIBRARY_ID, &source).unwrap();
    let back_delta = |pad: &copperpour_ipc::IpcPadDefinition| {
        let layers = pad.metadata.front_inner_back.as_ref().unwrap();
        let delta = layers.back.trapezoid_delta.unwrap();
        (delta.x_nm, delta.y_nm)
    };
    let pad = &library.pads[2];
    assert_eq!(back_delta(pad), (0, 300_000));
    let mirrored = super::apply::mirror_pad(pad, CopperStack::new(4).unwrap()).unwrap();
    assert_eq!(back_delta(&mirrored), (0, -300_000));
    assert!(mirrored.metadata.front_inner_back.unwrap().flipped);
}

/// Malformed pad stacks are refused with the pad named, where the pads are
/// read.
#[test]
fn a_malformed_padstack_is_refused_with_the_pad_named() {
    for (source, reason) in [
        (
            SOURCE.replacen("(layer \"Inner\"", "(layer \"Middle\"", 1),
            "pad stack layer 'Middle' is not supported",
        ),
        (
            SOURCE.replacen("(roundrect_rratio 0.25)", "", 1),
            "rounded pad stack layer requires 'roundrect_rratio'",
        ),
        (
            SOURCE
                .replace("(shape rect)", "(shape oval)")
                .replace("(offset 0.1 0)", "(offset 0.1 0) (rect_delta 0.1 0)"),
            "pad stack 'rect_delta' requires a trapezoid and at most one nonzero axis",
        ),
        (
            SOURCE.replace("(chamfer top_left)", ""),
            "pad stack chamfering requires a roundrect with both 'chamfer_ratio' (0 to 0.5) \
             and 'chamfer'",
        ),
        // KiCad writes a chamfered layer as a `roundrect` (`shapeName`).
        (
            SOURCE.replace(
                "(shape roundrect)\r\n\t\t\t\t(size 1.6 1.6)",
                "(shape rect)\r\n\t\t\t\t(size 1.6 1.6)",
            ),
            "pad stack chamfering requires a roundrect with both 'chamfer_ratio' (0 to 0.5) \
             and 'chamfer'",
        ),
    ] {
        assert_ne!(source, SOURCE, "{reason}");
        let error = format!(
            "{:#}",
            parse_library_footprint(LIBRARY_ID, &source).unwrap_err()
        );
        assert!(error.contains("pad '") && error.contains(reason), "{error}");
    }
}
