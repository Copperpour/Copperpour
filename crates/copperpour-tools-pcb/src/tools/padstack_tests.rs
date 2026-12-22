//! #1047: front/inner/back pad stacks through placement and the library
//! refresh, against KiCad 10.0.8's own placement of the same footprint
//! (`padstacks_ipc.README.md`).

use super::apply::{Resets, build_updated_instance};
use super::library_footprint::parse_library_footprint;
use super::normalize::normalized_items;
use super::plan::ChangedDomain;
use crate::tools::pcb_components::PreparedFootprintPlacement;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::transform::FootprintZoneFrame;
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
    refresh_on(capture, source, 4)
}

/// [`refresh`] on a board with `copper` copper layers.
fn refresh_on(
    capture: &[u8],
    source: &str,
    copper: u32,
) -> anyhow::Result<(
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
    bool,
)> {
    let library = parse_library_footprint(LIBRARY_ID, source)?;
    let prepared = build_updated_instance(
        &decode(capture),
        &library,
        CopperStack::new(copper).unwrap(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
        FootprintZoneFrame::Board,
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
/// placement, with the reason: a layer's own clearance or zone settings.
#[test]
fn what_a_padstack_cannot_carry_is_refused() {
    let layer_clearance = SOURCE.replace("(size 1.2 1.2)", "(size 1.2 1.2) (clearance 0.2)");
    let layer_zone = SOURCE.replace("(size 1.2 1.2)", "(size 1.2 1.2) (zone_connect 2)");
    for (source, reason) in [
        (
            layer_clearance.as_str(),
            "pad stack layer clause 'clearance'",
        ),
        (layer_zone.as_str(), "pad stack layer clause 'zone_connect'"),
    ] {
        let refused = refresh(CAPTURES[0].1, source).unwrap_err().to_string();
        assert_eq!(
            refused,
            format!("{reason} is not supported by typed library refresh")
        );
        let root = copperpour_sexp::parse_sexp(source).unwrap();
        let left_out = crate::tools::library_footprint::unsupported_features(&root).unwrap();
        assert_eq!(
            left_out.first(),
            Some(&format!("{reason} is not carried by typed placement"))
        );
    }
    // Placement reads the pads first, and the reader refuses a layer's own
    // zone connection, only `(zone_connect -1)` passing.
    let refused = crate::tools::pcb_components::extract_pad_definitions(&layer_zone).unwrap_err();
    assert_eq!(
        format!("{refused:#}"),
        "pad '1': pad stack layer clause 'zone_connect' is not supported"
    );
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
            CUSTOM.replacen("(layer \"In5.Cu\"", "(layer \"In99.Cu\"", 1),
            "pad stack layer 'In99.Cu' is not supported",
        ),
        (
            CUSTOM.replacen("(layer \"In5.Cu\"", "(layer \"In4.Cu\"", 1),
            "duplicate pad stack layer 'In4.Cu'",
        ),
        // A primitive point a flip could not negate, on a layer and on a
        // custom pad's own shape, which fills the layers a stack leaves out.
        (
            SHAPES.replacen("(start 0 0)", "(start 0 -1e30)", 1),
            "custom-shaped pad stack layer 'B.Cu': primitive 0 is outside KiCad's coordinate \
             range",
        ),
        (
            SHAPES.replace("(center 0 0.5)", "(center 0 -1e30)"),
            "custom pad '2': primitive 0 is outside KiCad's coordinate range",
        ),
        // KiCad writes a layer's primitives only for a custom shape
        // (`formatPadLayer`), and sends whatever it holds (`PADSTACK::Serialize`).
        (
            SOURCE.replacen(
                "(size 1.2 1.2)",
                "(size 1.2 1.2) (primitives (gr_circle (center 0 0) (end 0.7 0) (width 0)))",
                1,
            ),
            "pad stack layer clause 'primitives' is not supported",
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

/// The stock 3-pin header with pad 1 in KiCad's custom pad stack mode, saved
/// by KiCad: In1.Cu a 1.2 mm circle, every other copper layer the pad's own
/// 1.7 mm square, most of them with `(zone_connect -1)` (#1180).
const CUSTOM: &str =
    include_str!("../../../copperpour-core/tests/fixtures/padstacks_custom_kicad10.kicad_mod");

/// `source` placed on the front by placement, with the KIID KiCad gives it.
fn placed_custom(source: &str) -> kiapi::board::types::FootprintInstance {
    let prepared = PreparedFootprintPlacement::from_library(
        source, LIBRARY_ID, "J1", None, 100.0, 100.0, 0.0, "F.Cu", None,
    )
    .unwrap();
    assert_eq!(prepared.not_carried(None), Vec::<String>::new());
    let item = prepared
        .ipc_item(
            LIBRARY_ID,
            "J1",
            100.0,
            100.0,
            crate::tools::library_footprint::CarriedByKiCad::ALL,
        )
        .unwrap();
    let mut placed = decode(&item.value);
    placed.id = Some(kiapi::common::types::Kiid {
        value: "11111111-1111-1111-1111-111111111111".to_string(),
    });
    placed
}

/// Each copper entry of `pad`'s stack: its layer, shape and width in nm.
fn copper(pad: &kiapi::board::types::Pad) -> Vec<(i32, i32, i64)> {
    pad.pad_stack
        .as_ref()
        .unwrap()
        .copper_layers
        .iter()
        .map(|layer| (layer.layer, layer.shape, layer.size.unwrap().x_nm))
        .collect()
}

use kiapi::board::types::BoardLayer::{BlBCu, BlFCu, BlIn1Cu, BlIn2Cu};
use kiapi::board::types::PadStackShape::{PssCircle, PssRectangle};

/// Placement sends pad 1 as a `PST_CUSTOM` stack: the pad's own square on
/// F_Cu and an entry for each layer the library names, In1_Cu its circle, as
/// KiCad keeps a footprint it placed from the library until the board is
/// saved. Its `(zone_connect -1)` layers leave nothing out.
#[test]
fn placement_carries_a_custom_padstack_on_every_layer_it_names() {
    let placed = pads(&placed_custom(CUSTOM));
    assert_eq!(
        placed[0].pad_stack.as_ref().unwrap().r#type,
        kiapi::board::types::PadStackType::PstCustom as i32
    );
    let layers = copper(&placed[0]);
    assert_eq!(layers.len(), 32);
    assert_eq!(layers[0], (BlFCu as i32, PssRectangle as i32, 1_700_000));
    assert_eq!(layers[1], (BlIn1Cu as i32, PssCircle as i32, 1_200_000));
    assert!(
        layers[2..]
            .iter()
            .all(|&(_, shape, width)| (shape, width) == (PssRectangle as i32, 1_700_000))
    );
    assert_eq!(layers[31].0, BlBCu as i32);
    assert!(placed[1..].iter().all(|pad| {
        pad.pad_stack.as_ref().unwrap().r#type
            == kiapi::board::types::PadStackType::PstNormal as i32
    }));

    // Before KiCad flips it to the back of a 4-layer board, the board's
    // copper layers alone.
    let mut prepared = PreparedFootprintPlacement::from_library(
        CUSTOM, LIBRARY_ID, "J1", None, 100.0, 100.0, 0.0, "B.Cu", None,
    )
    .unwrap();
    assert!(prepared.has_custom_padstack());
    prepared.keep_board_copper(CopperStack::new(4).unwrap());
    let item = prepared
        .ipc_item(
            LIBRARY_ID,
            "J1",
            100.0,
            100.0,
            crate::tools::library_footprint::CarriedByKiCad::ALL,
        )
        .unwrap();
    let layers = copper(&pads(&decode(&item.value))[0]);
    assert_eq!(
        layers.iter().map(|layer| layer.0).collect::<Vec<_>>(),
        [BlFCu as i32, BlIn1Cu as i32, BlIn2Cu as i32, BlBCu as i32]
    );
}

/// The refresh of that footprint plans nothing, whatever order KiCad reports
/// its copper in, and sends the copper of the board's layers alone, as KiCad
/// holds the footprint once it has saved and loaded the board. A changed
/// inner layer plans `pads`, and the update is read back.
#[test]
fn a_custom_padstack_refreshes_on_the_board_layers() {
    let mut placed = placed_custom(CUSTOM);
    for item in &mut placed.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            pad.pad_stack.as_mut().unwrap().copper_layers.reverse();
            *item = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
        }
    }
    let placed = placed.encode_to_vec();
    let (updated, changed, reads_pads_back) = refresh(&placed, CUSTOM).unwrap();
    assert!(changed.is_empty(), "{changed:?}");
    assert!(reads_pads_back);
    assert_eq!(
        copper(&pads(&updated)[0]),
        [
            (BlFCu as i32, PssRectangle as i32, 1_700_000),
            (BlIn1Cu as i32, PssCircle as i32, 1_200_000),
            (BlIn2Cu as i32, PssRectangle as i32, 1_700_000),
            (BlBCu as i32, PssRectangle as i32, 1_700_000),
        ]
    );

    assert_eq!(CUSTOM.matches("(size 1.2 1.2)").count(), 1);
    let smaller = CUSTOM.replace("(size 1.2 1.2)", "(size 1.1 1.1)");
    let (_, changed, _) = refresh(&placed, &smaller).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
}

/// On a footprint flipped to the back of a 4-layer board, each layer's copper
/// moves to its flipped layer (`PADSTACK::FlipLayers` with
/// `BOARD::FlipLayer`): In1.Cu's circle to In2.Cu, the back's copper, here
/// made 1.6 mm, to F_Cu, and the pad's own to B_Cu, each mirrored (In1.Cu's
/// offset here). The layers the board lacks hold no copper and are left
/// out. The pad's clearance and thermal zone connection go to the back with
/// its own copper, so it has none and inherits on the front.
#[test]
fn a_flipped_custom_padstack_moves_each_layer_to_its_flipped_layer() {
    let back = CUSTOM.find("(layer \"B.Cu\"").unwrap();
    let mut source = CUSTOM.to_string();
    source.replace_range(
        back..,
        &CUSTOM[back..].replacen("(size 1.7 1.7)", "(size 1.6 1.6)", 1),
    );
    let source = source
        .replacen(
            "(remove_unused_layers no)",
            "(remove_unused_layers no) (clearance 0.25) (zone_connect 2)",
            1,
        )
        .replace("(size 1.2 1.2)", "(size 1.2 1.2) (offset 0 0.2)");
    let mut placed = placed_custom(&source);
    placed.layer = BlBCu as i32;
    let (updated, _, _) = refresh(&placed.encode_to_vec(), &source).unwrap();
    let pad = &pads(&updated)[0];
    assert_eq!(
        copper(pad),
        [
            (BlFCu as i32, PssRectangle as i32, 1_600_000),
            (BlIn1Cu as i32, PssRectangle as i32, 1_700_000),
            (BlIn2Cu as i32, PssCircle as i32, 1_200_000),
            (BlBCu as i32, PssRectangle as i32, 1_700_000),
        ]
    );
    let in2 = &pad.pad_stack.as_ref().unwrap().copper_layers[2];
    assert_eq!(in2.offset.unwrap().y_nm, -200_000);
    assert_eq!(pad.copper_clearance_override, None);
    assert_eq!(
        pad.pad_stack
            .as_ref()
            .unwrap()
            .zone_settings
            .as_ref()
            .unwrap()
            .zone_connection,
        kiapi::board::types::ZoneConnectionStyle::ZcsInherited as i32
    );
}

/// On a two-layer board a custom stack keeps its F_Cu and B_Cu copper alone,
/// while a front/inner/back stack keeps its inner entry, which KiCad reports
/// whatever the board: the first half guards the trim's custom-only rule.
#[test]
fn on_two_layers_only_a_custom_padstack_drops_its_inner_copper() {
    let (updated, changed, _) = refresh_on(CAPTURES[0].1, SOURCE, 2).unwrap();
    assert!(changed.is_empty(), "{changed:?}");
    assert!(pads(&updated).iter().all(|pad| copper(pad).len() == 3));

    let (updated, _, _) = refresh_on(&placed_custom(CUSTOM).encode_to_vec(), CUSTOM, 2).unwrap();
    assert_eq!(
        copper(&pads(&updated)[0]),
        [
            (BlFCu as i32, PssRectangle as i32, 1_700_000),
            (BlBCu as i32, PssRectangle as i32, 1_700_000),
        ]
    );
}

/// A custom stack that leaves out a copper layer, as a footprint saved from a
/// board with fewer layers does, has the pad's own copper there, as KiCad
/// reads it (`PADSTACK::CopperLayer` falls back to F_Cu): without In1.Cu's
/// circle, In1_Cu holds the pad's square.
#[test]
fn a_layer_a_custom_padstack_leaves_out_holds_the_pads_own_copper() {
    let start = CUSTOM.find("(layer \"In1.Cu\"").unwrap();
    let end = CUSTOM.find("(layer \"In2.Cu\"").unwrap();
    let source = format!("{}{}", &CUSTOM[..start], &CUSTOM[end..]);
    let layers = copper(&pads(&placed_custom(&source))[0]);
    assert_eq!(layers.len(), 32);
    assert_eq!(layers[1], (BlIn1Cu as i32, PssRectangle as i32, 1_700_000));
}

/// The stock 3-pin header with custom-shaped copper, saved by KiCad
/// (`padstacks_custom_shapes_kicad10.README.md`): pad 1 a custom stack with custom In1.Cu and
/// B.Cu, pad 2 a front/inner/back stack with custom front and back, pad 3 a
/// plain custom pad (#1180).
const SHAPES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/padstacks_custom_shapes_kicad10.kicad_mod"
);

/// Each custom primitive of `layer`: its kind and points in nm, as KiCad's
/// API names them (a segment's ends, an arc's start, mid and end, a circle's
/// centre and radius point, a rectangle's corners, a polygon's outline).
fn primitives(layer: &kiapi::board::types::PadStackLayer) -> Vec<(&'static str, Vec<(i64, i64)>)> {
    use kiapi::common::types::{graphic_shape::Geometry, poly_line_node};
    let xy = |point: &Option<kiapi::common::types::Vector2>| {
        let point = point.unwrap();
        (point.x_nm, point.y_nm)
    };
    layer
        .custom_shapes
        .iter()
        .map(
            |shape| match shape.shape.as_ref().unwrap().geometry.as_ref().unwrap() {
                Geometry::Segment(segment) => {
                    ("segment", vec![xy(&segment.start), xy(&segment.end)])
                }
                Geometry::Arc(arc) => ("arc", vec![xy(&arc.start), xy(&arc.mid), xy(&arc.end)]),
                Geometry::Circle(circle) => {
                    ("circle", vec![xy(&circle.center), xy(&circle.radius_point)])
                }
                Geometry::Rectangle(rectangle) => (
                    "rectangle",
                    vec![xy(&rectangle.top_left), xy(&rectangle.bottom_right)],
                ),
                Geometry::Polygon(polygons) => (
                    "polygon",
                    polygons.polygons[0]
                        .outline
                        .as_ref()
                        .unwrap()
                        .nodes
                        .iter()
                        .map(|node| match node.geometry {
                            Some(poly_line_node::Geometry::Point(point)) => {
                                (point.x_nm, point.y_nm)
                            }
                            _ => panic!("a polygon of points"),
                        })
                        .collect(),
                ),
                other => panic!("unexpected primitive {other:?}"),
            },
        )
        .collect()
}

/// `pad`'s copper entry on `layer`.
fn entry(
    pad: &kiapi::board::types::Pad,
    layer: kiapi::board::types::BoardLayer,
) -> &kiapi::board::types::PadStackLayer {
    pad.pad_stack
        .as_ref()
        .unwrap()
        .copper_layers
        .iter()
        .find(|entry| entry.layer == layer as i32)
        .unwrap()
}

use kiapi::board::types::PadStackShape::PssCustom;

/// The arc on pad 1's and pad 2's B.Cu, in nm.
const BACK_ARC: [(i64, i64); 3] = [(600_000, 200_000), (0, 800_000), (-600_000, 200_000)];

/// Placement carries custom-shaped copper on a pad stack layer, with its
/// anchor and primitives in the pad's own millimetres, as
/// `PADSTACK::unpackCopperLayer` reads them: pad 1's In1.Cu and B.Cu, and
/// pad 2's custom front, its own shape, and back. Nothing is left out.
#[test]
fn placement_carries_custom_shaped_padstack_layers() {
    let placed = pads(&placed_custom(SHAPES));
    let in1 = entry(&placed[0], BlIn1Cu);
    assert_eq!(
        (in1.shape, in1.custom_anchor_shape, in1.size.unwrap().x_nm),
        (PssCustom as i32, PssCircle as i32, 1_200_000)
    );
    assert_eq!(
        primitives(in1),
        [
            (
                "polygon",
                vec![(0, 300_000), (800_000, 1_100_000), (-400_000, 1_100_000)]
            ),
            ("rectangle", vec![(-300_000, 200_000), (300_000, 900_000)]),
        ]
    );
    let back = entry(&placed[0], BlBCu);
    assert_eq!(
        (
            back.shape,
            back.custom_anchor_shape,
            back.size.unwrap().x_nm
        ),
        (PssCustom as i32, PssRectangle as i32, 1_400_000)
    );
    assert_eq!(
        primitives(back),
        [
            ("segment", vec![(0, 0), (900_000, 600_000)]),
            ("arc", BACK_ARC.to_vec()),
            ("circle", vec![(0, 700_000), (300_000, 700_000)]),
        ]
    );
    assert_eq!(
        placed[1].pad_stack.as_ref().unwrap().r#type,
        kiapi::board::types::PadStackType::PstFrontInnerBack as i32
    );
    let front = entry(&placed[1], BlFCu);
    assert_eq!(
        (front.shape, front.custom_anchor_shape),
        (PssCustom as i32, PssCircle as i32)
    );
    assert_eq!(
        primitives(front),
        [
            ("circle", vec![(0, 500_000), (450_000, 500_000)]),
            ("segment", vec![(0, 0), (800_000, 500_000)]),
        ]
    );
    assert_eq!(entry(&placed[1], BlIn1Cu).shape, PssCircle as i32);
    assert_eq!(
        primitives(entry(&placed[1], BlBCu)),
        [("arc", BACK_ARC.to_vec())]
    );
}

/// The refresh of that footprint plans nothing, and a primitive moved on a
/// custom-shaped layer plans `pads`.
#[test]
fn a_custom_shaped_padstack_layer_refreshes() {
    let placed = placed_custom(SHAPES).encode_to_vec();
    let (_, changed, _) = refresh(&placed, SHAPES).unwrap();
    assert!(changed.is_empty(), "{changed:?}");

    assert_eq!(SHAPES.matches("(xy 0.8 1.1)").count(), 1);
    let moved = SHAPES.replace("(xy 0.8 1.1)", "(xy 0.7 1.1)");
    let (_, changed, _) = refresh(&placed, &moved).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
}

/// On a footprint flipped to the back, every custom primitive is mirrored
/// across the pad's X axis, as `PAD::FlipPrimitives` mirrors it
/// (`EDA_SHAPE::flip`: each point's Y negated, an arc's ends swapped), on
/// whichever layer `PADSTACK::FlipLayers` moves it to: pad 1's In1.Cu to
/// In2_Cu and its B.Cu to F_Cu on a 4-layer board, pad 2's front and back
/// swapped, and pad 3's own shape.
#[test]
fn a_flipped_footprint_mirrors_its_custom_primitives() {
    let mut placed = placed_custom(SHAPES);
    placed.layer = BlBCu as i32;
    let (updated, _, _) = refresh(&placed.encode_to_vec(), SHAPES).unwrap();
    let flipped = pads(&updated);
    let mirrored_arc = (
        "arc",
        vec![(-600_000, -200_000), (0, -800_000), (600_000, -200_000)],
    );
    assert_eq!(
        primitives(entry(&flipped[0], BlIn2Cu)),
        [
            (
                "polygon",
                vec![(0, -300_000), (800_000, -1_100_000), (-400_000, -1_100_000)]
            ),
            ("rectangle", vec![(-300_000, -200_000), (300_000, -900_000)]),
        ]
    );
    assert_eq!(
        primitives(entry(&flipped[0], BlFCu)),
        [
            ("segment", vec![(0, 0), (900_000, -600_000)]),
            mirrored_arc.clone(),
            ("circle", vec![(0, -700_000), (300_000, -700_000)]),
        ]
    );
    assert_eq!(primitives(entry(&flipped[1], BlFCu)), [mirrored_arc]);
    assert_eq!(
        primitives(entry(&flipped[1], BlBCu)),
        [
            ("circle", vec![(0, -500_000), (450_000, -500_000)]),
            ("segment", vec![(0, 0), (800_000, -500_000)]),
        ]
    );
    assert_eq!(
        primitives(entry(&flipped[2], BlFCu)),
        [
            (
                "rectangle",
                vec![(-300_000, -200_000), (600_000, -1_000_000)]
            ),
            (
                "polygon",
                vec![(0, -400_000), (900_000, -1_200_000), (-500_000, -1_200_000)]
            ),
            (
                "arc",
                vec![(-700_000, -300_000), (0, -1_000_000), (700_000, -300_000)]
            ),
        ]
    );
}

/// A footprint KiCad has just flipped holds its custom primitives on B.Cu
/// (`PCB_SHAPE::Flip` flips each primitive's layer), and on F.Cu once the
/// board is reloaded: either way the refresh plans no change for them.
#[test]
fn a_custom_primitives_layer_plans_no_change() {
    let mut placed = placed_custom(SHAPES);
    placed.layer = BlBCu as i32;
    let (mut flipped, _, _) = refresh(&placed.encode_to_vec(), SHAPES).unwrap();
    flipped.id = placed.id.clone();
    for item in &mut flipped.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            for layer in &mut pad.pad_stack.as_mut().unwrap().copper_layers {
                for shape in &mut layer.custom_shapes {
                    shape.layer = BlBCu as i32;
                }
            }
            *item = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
        }
    }
    let (_, changed, _) = refresh(&flipped.encode_to_vec(), SHAPES).unwrap();
    assert!(changed.is_empty(), "{changed:?}");
}

/// A refresh plan revision from before #1180 cannot authorize this planner,
/// which plans no change for a back-side footprint whose plain custom pads'
/// primitives KiCad holds mirrored, where the earlier planner, which did not
/// mirror them, planned `pads` for the same inputs.
#[tokio::test]
async fn a_refresh_refuses_a_plan_revision_from_before_custom_primitives_were_mirrored() {
    use super::tests::{
        library_project, result_json, served, served_call, spawn_planner_mock_keeping,
    };
    // `footprint-refresh-plan-v3`'s revision for these same inputs: this
    // test's dry run with the tag set back to v3 returns it.
    let old_revision = "54825cffb70db40d5f14609dcd535a51a679d6035b12513b0347b0095856d881";
    // Pads 2 and 3 plain custom pads, which the earlier planner took.
    let source = without_padstacks(SHAPES);
    let mut placed = placed_custom(&source);
    placed.layer = BlBCu as i32;
    // The planner mock reports a 2-layer board.
    let (mut held, _, _) = refresh_on(&placed.encode_to_vec(), &source, 2).unwrap();
    held.id = placed.id.clone();
    let (nickname, entry) = LIBRARY_ID.split_once(':').unwrap();
    let (_temp, board) = library_project(nickname, entry, &source);
    let mock = spawn_planner_mock_keeping(
        &board,
        vec![copperpour_ipc::builders::pack_any(
            &held,
            "kiapi.board.types.FootprintInstance",
        )],
        false,
        true,
    );
    let handler = served(mock.kicad.address()).await;
    let fresh = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(fresh["status"], "noop", "{fresh}");
    assert_ne!(fresh["plan_revision"], old_revision, "{fresh}");
    let refused = served_call(
        &handler,
        serde_json::json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": old_revision,
        }),
    )
    .await;
    let body = result_json(&refused);
    assert_eq!(body["status"], "conflict", "{body}");
    assert_eq!(
        body["diagnostics"][0]["code"], "stale_plan_revision",
        "{body}"
    );
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
}

/// What a custom-shaped layer's shape cannot carry is refused with the pad
/// and the layer named, as for a custom pad's own shape.
#[test]
fn a_custom_shaped_layer_kicad_cannot_take_is_refused_with_the_layer_named() {
    assert_eq!(SHAPES.matches("(gr_line").count(), 2);
    let curve = SHAPES.replacen(
        "(gr_line",
        "(gr_curve (pts (xy 0 0) (xy 0.2 0) (xy 0.4 0.2) (xy 0.4 0.4)) (width 0.1)) (gr_line",
        1,
    );
    let error = format!(
        "{:#}",
        parse_library_footprint(LIBRARY_ID, &curve).unwrap_err()
    );
    assert!(
        error.contains("pad '1'")
            && error.contains("custom-shaped pad stack layer 'B.Cu'")
            && error.contains("gr_curve"),
        "{error}"
    );
}
