//! #1047: rule areas inside footprints through placement and the library
//! refresh, against KiCad 10.0.8's own placement of stock footprints
//! (`rule_areas_ipc.README.md`).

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

const LAYER_MARKER: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rule_areas_layer_marker_kicad10.kicad_mod"
);
const TOOLING_HOLE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rule_areas_tooling_hole_kicad10.kicad_mod"
);
const OSCILLATOR: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rule_areas_oscillator_kicad10.kicad_mod");
const TAG_CONNECT: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rule_areas_tag_connect_kicad10.kicad_mod"
);
const HIROSE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rule_areas_hirose_kicad10.kicad_mod");

/// KiCad's report of each stock footprint it placed on a 4-layer board, and
/// the stock file it placed.
const CAPTURES: [(&str, &[u8], &str); 8] = [
    (
        "MK1",
        include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_layer_marker_front_0_ipc.bin"
        ),
        LAYER_MARKER,
    ),
    (
        "MK2",
        include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_layer_marker_back_90_ipc.bin"
        ),
        LAYER_MARKER,
    ),
    (
        "H1",
        include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_tooling_hole_front_90_ipc.bin"
        ),
        TOOLING_HOLE,
    ),
    (
        "H2",
        include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_tooling_hole_back_0_ipc.bin"
        ),
        TOOLING_HOLE,
    ),
    (
        "Y1",
        include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_oscillator_front_0_ipc.bin"
        ),
        OSCILLATOR,
    ),
    (
        "Y2",
        include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_oscillator_back_90_ipc.bin"
        ),
        OSCILLATOR,
    ),
    (
        "J1",
        include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_tag_connect_front_90_ipc.bin"
        ),
        TAG_CONNECT,
    ),
    (
        "J2",
        include_bytes!("../../../copperpour-core/tests/fixtures/rule_areas_hirose_back_0_ipc.bin"),
        HIROSE,
    ),
];

fn decode(capture: &[u8]) -> kiapi::board::types::FootprintInstance {
    kiapi::board::types::FootprintInstance::decode(capture).unwrap()
}

fn library_id(footprint: &kiapi::board::types::FootprintInstance) -> String {
    let id = footprint.definition.as_ref().unwrap().id.as_ref().unwrap();
    format!("{}:{}", id.library_nickname, id.entry_name)
}

fn zones(footprint: &kiapi::board::types::FootprintInstance) -> Vec<Vec<u8>> {
    normalized_items(footprint.definition.as_ref().unwrap(), "Zone").unwrap()
}

/// An update, the domains it plans, and whether it reads the rule areas back.
type Refreshed = (
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
    bool,
);

/// The refresh of KiCad's placed footprint `capture` from `source`: the
/// update it builds, the domains it plans and whether it reads the rule
/// areas back.
fn refresh(capture: &[u8], source: &str) -> anyhow::Result<Refreshed> {
    refresh_in(FootprintZoneFrame::Board, capture, source)
}

/// [`refresh`], for a KiCad with footprint zones in `zone_frame`.
fn refresh_in(
    zone_frame: FootprintZoneFrame,
    capture: &[u8],
    source: &str,
) -> anyhow::Result<Refreshed> {
    let current = decode(capture);
    let library = parse_library_footprint(&library_id(&current), source)?;
    let prepared = build_updated_instance(
        &current,
        &library,
        CopperStack::new(4).unwrap(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
        zone_frame,
    )?;
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    Ok((
        updated,
        prepared.changed_domains,
        prepared.expected_rule_areas.is_some(),
    ))
}

/// A stock footprint KiCad placed, with rule areas, plans no change, on the
/// front and flipped to the back: rule areas on `*.Cu` and on all 32 copper
/// layers by name (KiCad keeps the board's four when it saves), with
/// non-copper layers, full hatching and a name. The update holds KiCad's own
/// rule areas and reads them back.
#[test]
fn kicad_placed_rule_areas_match_their_library() {
    for (reference, capture, source) in CAPTURES {
        let (updated, changed, reads_back) = refresh(capture, source).unwrap();
        assert!(changed.is_empty(), "{reference}: {changed:?}");
        assert!(reads_back, "{reference}");
        assert!(!zones(&updated).is_empty(), "{reference}");
        assert_eq!(zones(&updated), zones(&decode(capture)), "{reference}");
    }
}

/// Placement builds the front footprints' rule areas as KiCad placed them,
/// with every copper layer the library names: KiCad keeps them all until it
/// saves the board, where it keeps the board's (`format( const ZONE* )`), so
/// the copper layers past a 4-layer board are left out of the comparison.
#[test]
fn placement_carries_rule_areas_as_kicad_places_them() {
    use kiapi::board::types::BoardLayer;
    let beyond_four_layers =
        |layer: &i32| (BoardLayer::BlIn3Cu as i32..=BoardLayer::BlIn30Cu as i32).contains(layer);
    for (reference, capture, source) in CAPTURES {
        let kicad = decode(capture);
        if kicad.layer != BoardLayer::BlFCu as i32 {
            continue;
        }
        let position = kicad.position.unwrap();
        let (x, y) = (
            copperpour_ipc::builders::nm_to_mm(position.x_nm),
            copperpour_ipc::builders::nm_to_mm(position.y_nm),
        );
        let rotation = kicad.orientation.unwrap().value_degrees;
        let lib_id = library_id(&kicad);
        let prepared = PreparedFootprintPlacement::from_library(
            source, &lib_id, reference, None, x, y, rotation, "F.Cu", None,
        )
        .unwrap();
        assert!(
            prepared
                .not_carried(None)
                .iter()
                .all(|reason| !reason.contains("zone")),
            "{reference}: {:?}",
            prepared.not_carried(None)
        );
        let item = prepared
            .ipc_item(
                &lib_id,
                reference,
                x,
                y,
                crate::tools::library_footprint::CarriedByKiCad::ALL,
            )
            .unwrap();
        let mut built = decode(&item.value);
        for item in &mut built.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.Zone") {
                let mut zone = kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap();
                zone.layers.retain(|layer| !beyond_four_layers(layer));
                *item = copperpour_ipc::builders::pack_any(&zone, "kiapi.board.types.Zone");
            }
        }
        assert_eq!(zones(&built), zones(&kicad), "{reference}");
    }
}

/// A changed rule area, or one the library dropped, plans `rule_areas`, and
/// the update is read back.
#[test]
fn a_changed_rule_area_plans_rule_areas() {
    let (reference, capture, source) = CAPTURES[7];
    assert_eq!(
        source.matches("(tracks not_allowed)").count(),
        1,
        "{reference}"
    );
    let tracks = source.replace("(tracks not_allowed)", "(tracks allowed)");
    let (_, changed, _) = refresh(capture, &tracks).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::RuleAreas]));

    let start = source.find("\t(zone").unwrap();
    let end = start + source[start..].find("\r\n\t)\r\n").unwrap() + "\r\n\t)\r\n".len();
    let dropped = format!("{}{}", &source[..start], &source[end..]);
    assert!(!dropped.contains("(zone"));
    let (updated, changed, reads_back) = refresh(capture, &dropped).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::RuleAreas]));
    assert!(reads_back, "the rule area the board loses is read back");
    assert!(zones(&updated).is_empty());

    // Rotated and flipped, a moved corner is seen.
    let (reference, capture, source) = CAPTURES[5];
    let moved = source.replacen("(xy -0.15 -1.3)", "(xy -0.15 -1.35)", 1);
    assert_ne!(moved, source, "{reference}");
    let (_, changed, _) = refresh(capture, &moved).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::RuleAreas]));
}

/// #1200 beside #1047: a footprint with both a rule area and its own zone
/// connection is refreshed with both, and each is compared on its own. A
/// changed rule area plans `rule_areas` either way; the library's zone
/// connection plans `clearance_overrides` and reaches the footprint only with
/// `reset_clearance_overrides`, as KiCad's `ExchangeFootprint` does. The
/// rebuilt and read-back rule area is KiCad's with only the changed keepout.
/// Inline because no stock footprint has both: the clause goes where KiCad
/// writes it, before `(attr …)`.
#[test]
fn a_rule_area_and_a_footprint_zone_connection_are_both_refreshed() {
    use kiapi::board::types::ZoneConnectionStyle;
    let (reference, capture, source) = CAPTURES[7];
    assert_eq!(source.matches("\t(attr smd)").count(), 1, "{reference}");
    assert_eq!(
        source.matches("(tracks not_allowed)").count(),
        1,
        "{reference}"
    );
    let both = source
        .replace("\t(attr smd)", "\t(zone_connect 2)\r\n\t(attr smd)")
        .replace("(tracks not_allowed)", "(tracks allowed)");
    let current = decode(capture);
    let library = parse_library_footprint(&library_id(&current), &both).unwrap();
    // KiCad's rule area with tracks allowed: the only change the library made.
    let mut expected = current.clone();
    for item in &mut expected.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Zone") {
            let mut zone = kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap();
            let Some(kiapi::board::types::zone::Settings::RuleAreaSettings(settings)) =
                zone.settings.as_mut()
            else {
                panic!("{reference}: KiCad's zone is not a rule area");
            };
            assert!(settings.keepout_tracks, "{reference}");
            settings.keepout_tracks = false;
            *item = copperpour_ipc::builders::pack_any(&zone, "kiapi.board.types.Zone");
        }
    }
    for (clearance_overrides, domains, connection) in [
        (
            false,
            BTreeSet::from([ChangedDomain::RuleAreas]),
            ZoneConnectionStyle::ZcsInherited,
        ),
        (
            true,
            BTreeSet::from([ChangedDomain::RuleAreas, ChangedDomain::ClearanceOverrides]),
            ZoneConnectionStyle::ZcsFull,
        ),
    ] {
        let prepared = build_updated_instance(
            &current,
            &library,
            CopperStack::new(4).unwrap(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets {
                clearance_overrides,
                ..Resets::default()
            },
            FootprintZoneFrame::Board,
        )
        .unwrap();
        assert_eq!(prepared.changed_domains, domains, "{clearance_overrides}");
        assert_eq!(
            prepared.expected_rule_areas,
            Some(zones(&expected)),
            "{clearance_overrides}"
        );
        let updated =
            kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
        assert_eq!(
            updated.overrides.unwrap_or_default().zone_connection,
            connection as i32,
            "{clearance_overrides}"
        );
        assert_eq!(zones(&updated), zones(&expected), "{clearance_overrides}");
    }
}

/// What a footprint zone cannot carry is refused by the refresh and left out
/// of placement, with the reason: a copper zone, an outline with arcs, a
/// layer wildcard other than `*.Cu`, and a clause KiCad's API has no place
/// for.
#[test]
fn what_a_rule_area_cannot_carry_is_refused() {
    let (_, capture, source) = CAPTURES[7];
    let keepout_start = source.find("\t\t(keepout").unwrap();
    let placement_end = source[keepout_start..].find("\t\t(fill").unwrap() + keepout_start;
    let copper = format!("{}{}", &source[..keepout_start], &source[placement_end..]);
    let arcs = source.replacen(
        "(pts\r\n",
        "(pts\r\n\t\t\t\t(arc (start 0 0) (mid 0.1 0.1) (end 0.2 0))\r\n",
        1,
    );
    let wildcard = source.replacen("(layers \"F.Cu\")", "(layers \"F.Cu\" \"*.Mask\")", 1);
    let teardrop = source.replacen(
        "\t\t(name \"keepout\")",
        "\t\t(name \"keepout\")\r\n\t\t(attr (teardrop (type padvia)))",
        1,
    );
    for (changed, reason) in [
        (&copper, "a copper zone in a footprint"),
        (&arcs, "a rule area outline with arcs"),
        (&wildcard, "rule area layer '*.Mask'"),
        (&teardrop, "rule area clause 'attr'"),
    ] {
        assert_ne!(changed, source, "{reason}");
        let refused = refresh(capture, changed).unwrap_err().to_string();
        assert_eq!(
            refused,
            format!("{reason} is not supported by typed library refresh")
        );
        let root = copperpour_sexp::parse_sexp(changed).unwrap();
        assert_eq!(
            crate::tools::library_footprint::unsupported_features(&root).unwrap(),
            vec![format!("{reason} is not carried by typed placement")]
        );
        // Placement goes ahead without that zone.
        assert!(
            crate::tools::library_footprint::rule_areas(&root)
                .unwrap()
                .is_empty()
        );
    }
}

/// A rule area reads as KiCad's parser reads it: no `hatch` is no hatching at
/// KiCad's 0.5 mm pitch, a `group` placement rule, a priority, and `F&B.Cu`.
#[test]
fn a_rule_area_reads_as_kicad_parses_it() {
    use kiapi::board::types::{PlacementRuleSourceType, ZoneBorderStyle};
    let (_, _, source) = CAPTURES[7];
    let changed = source
        .replacen("\t\t(hatch edge 0.5)\r\n", "\t\t(priority 3)\r\n", 1)
        .replacen("(layers \"F.Cu\")", "(layers \"F&B.Cu\")", 1)
        .replacen("(sheetname \"\")", "(group \"PWR\") (enabled yes)", 1);
    assert_eq!(changed.matches("(priority 3)").count(), 1);
    let root = copperpour_sexp::parse_sexp(&changed).unwrap();
    let areas = crate::tools::library_footprint::rule_areas(&root).unwrap();
    let [area] = areas.as_slice() else {
        panic!("one rule area: {areas:?}");
    };
    assert_eq!(area.layers, ["F.Cu", "B.Cu"]);
    assert_eq!(area.priority, 3);
    assert_eq!(area.name, "keepout");
    assert_eq!(area.border.style, ZoneBorderStyle::ZbsSolid as i32);
    assert_eq!(area.border.pitch.unwrap().value_nm, 500_000);
    assert!(area.settings.placement_enabled);
    assert_eq!(
        area.settings.placement_source_type,
        PlacementRuleSourceType::PrstGroup as i32
    );
    assert_eq!(area.settings.placement_source, "PWR");
    assert_eq!(area.polygons.len(), 1);

    // Older files have no `pads` or `footprints`: `parseZONE` allows both.
    // J2's rule area allows both, so its refresh stays unchanged without them.
    let (_, capture, source) = CAPTURES[7];
    let older = source.replacen("\t\t\t(pads allowed)\r\n", "", 1).replacen(
        "\t\t\t(footprints allowed)\r\n",
        "",
        1,
    );
    assert!(!older.contains("(pads ") && !older.contains("(footprints "));
    let (_, changed, _) = refresh(capture, &older).unwrap();
    assert!(changed.is_empty(), "{changed:?}");
}

/// A malformed rule area is refused with its index, where the rule areas are
/// read.
#[test]
fn a_malformed_rule_area_is_refused() {
    let (_, capture, source) = CAPTURES[7];
    for (changed, reason) in [
        (
            source.replacen("\t\t\t(tracks not_allowed)\r\n", "", 1),
            "rule area keepout must set tracks, vias and copperpour",
        ),
        (
            source.replacen("(copperpour not_allowed)", "(copperpour maybe)", 1),
            "rule area keepout 'copperpour' must be allowed or not_allowed",
        ),
        (
            source.replacen("(hatch edge 0.5)", "(hatch dotted 0.5)", 1),
            "rule area hatch 'dotted' is not none, edge or full",
        ),
    ] {
        assert_ne!(changed, source, "{reason}");
        let error = format!("{:#}", refresh(capture, &changed).unwrap_err());
        assert!(
            error.contains("rule area 0") && error.contains(reason),
            "{error}"
        );
    }
}

/// The oscillator as KiCad 11.0.0-rc1 reports it, its rule area in the
/// footprint's frame: at 110/120 mm flipped to the back at -90°, at
/// 100/140 mm at 90° and at 120/140 mm at 30° (`rule_areas_ipc.README.md`).
const KICAD_11_BACK_90: &[u8] = include_bytes!(
    "../../../copperpour-core/tests/fixtures/rule_areas_oscillator_back_90_kicad11_ipc.bin"
);
const KICAD_11_FRONT_90: &[u8] = include_bytes!(
    "../../../copperpour-core/tests/fixtures/rule_areas_oscillator_front_90_kicad11_ipc.bin"
);
const KICAD_11_FRONT_30: &[u8] = include_bytes!(
    "../../../copperpour-core/tests/fixtures/rule_areas_oscillator_front_30_kicad11_ipc.bin"
);

/// #1680: the refresh builds the rule area KiCad 11 holds, on the back and at
/// an angle too, and plans no change to it. In board coordinates, as KiCad 10
/// takes it, it would be planned as changed.
#[test]
fn kicad_11_rule_areas_match_their_library() {
    for (name, capture) in [
        ("back 90", KICAD_11_BACK_90),
        ("front 90", KICAD_11_FRONT_90),
        ("front 30", KICAD_11_FRONT_30),
    ] {
        let (updated, changed, reads_back) =
            refresh_in(FootprintZoneFrame::Footprint, capture, OSCILLATOR).unwrap();
        assert!(!changed.contains(&ChangedDomain::RuleAreas), "{name}");
        assert!(reads_back, "{name}");
        assert_eq!(zones(&updated).len(), 1, "{name}");
        assert_eq!(zones(&updated), zones(&decode(capture)), "{name}");

        let (_, changed, _) = refresh(capture, OSCILLATOR).unwrap();
        assert!(changed.contains(&ChangedDomain::RuleAreas), "{name}");
    }
}

/// `tool` called through served dispatch on a KiCad of `version` holding
/// `footprints`, beside a project library with the oscillator; the
/// footprints it holds afterwards. They are held without
/// their pads, so that the copper check has nothing to ask the double.
async fn served_on(
    version: (u32, u32, u32),
    footprints: &[&[u8]],
    tool: &str,
    arguments: serde_json::Value,
) -> Vec<kiapi::board::types::FootprintInstance> {
    let (result, held) = call_on(Some(version), footprints, tool, arguments).await;
    crate::test_support::ok_json(&result);
    assert_eq!(held.updates + held.creates, 1, "{tool}");
    held.items.iter().map(|item| decode(&item.value)).collect()
}

/// [`served_on`]'s call: its result and what KiCad holds after it. `None` is
/// a KiCad that answers `GetVersion` without a version.
async fn call_on(
    version: Option<(u32, u32, u32)>,
    footprints: &[&[u8]],
    tool: &str,
    mut arguments: serde_json::Value,
) -> (
    crate::mcp::protocol::CallToolResult,
    crate::tools::pcb_board::board_mock::ItemStore,
) {
    use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
    use std::sync::{Arc, Mutex};
    let id = library_id(&decode(KICAD_11_FRONT_30));
    let (nickname, name) = id.split_once(':').unwrap();
    let (_dir, board) = super::tests::library_project(nickname, name, OSCILLATOR);
    arguments["board"] = serde_json::json!(board);
    let store = Arc::new(Mutex::new(ItemStore {
        items: footprints
            .iter()
            .map(|capture| {
                let mut footprint = decode(capture);
                let items = &mut footprint.definition.as_mut().unwrap().items;
                items.retain(|item| !item.type_url.ends_with("kiapi.board.types.Pad"));
                copperpour_ipc::builders::pack_any(
                    &footprint,
                    "kiapi.board.types.FootprintInstance",
                )
            })
            .collect(),
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |_| {},
        move |command, _| {
            command.type_url.ends_with("GetVersion").then(|| {
                let version =
                    version.map(|(major, minor, patch)| kiapi::common::types::KiCadVersion {
                        major,
                        minor,
                        patch,
                        full_version: format!("{major}.{minor}.{patch}"),
                    });
                copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetVersionResponse { version },
                    "kiapi.common.commands.GetVersionResponse",
                )
            })
        },
    );
    let handler = super::tests::served(server.address()).await;
    let result = crate::test_support::served_call(&handler, tool, arguments).await;
    let held = std::mem::take(&mut *store.lock().unwrap());
    (result, held)
}

/// #1680: without KiCad's version a footprint that owns a rule area is not
/// sent, since either frame could be wrong.
#[tokio::test]
async fn a_footprint_with_a_rule_area_is_not_sent_without_kicads_version() {
    use serde_json::json;
    let placed = json!({ "reference": "Y3", "x": 120.0, "y": 140.0, "rotation": 180.0 });
    let footprint = library_id(&decode(KICAD_11_FRONT_90));
    for (tool, arguments) in [
        (
            "set_component_placements",
            json!({ "placements": [placed] }),
        ),
        (
            "move_component",
            json!({ "reference": "Y3", "x": 120.0, "y": 140.0 }),
        ),
        (
            "rotate_component",
            json!({ "reference": "Y3", "rotation": 180.0 }),
        ),
        (
            "place_component",
            json!({ "footprint": footprint, "reference": "Y9", "x": 1.0, "y": 1.0 }),
        ),
    ] {
        let (result, held) = call_on(None, &[KICAD_11_FRONT_90], tool, arguments).await;
        let body = crate::test_support::result_json(&result);
        assert!(result.is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{tool}: {body}");
        assert!(
            body.to_string().contains("did not contain a KiCad version"),
            "{tool}: {body}"
        );
        assert_eq!((held.updates, held.creates), (0, 0), "{tool}");
    }
}

/// #1680: each tool that moves or turns a footprint leaves its rule area on
/// KiCad 11 as KiCad holds it at any pose, and on KiCad 10 carries it to
/// where the library puts it at the new pose, in board coordinates.
#[tokio::test]
async fn a_moved_or_turned_footprint_keeps_its_rule_area_in_place() {
    use serde_json::json;
    const KICAD_10_FRONT_0: &[u8] = include_bytes!(
        "../../../copperpour-core/tests/fixtures/rule_areas_oscillator_front_0_ipc.bin"
    );
    let reference = |capture: &[u8]| {
        let field = decode(capture).reference_field;
        copperpour_ipc::builders::field_text(field.as_ref()).to_string()
    };
    for (version, capture, frame) in [
        ((11, 0, 0), KICAD_11_FRONT_90, FootprintZoneFrame::Footprint),
        ((10, 99, 0), KICAD_11_BACK_90, FootprintZoneFrame::Footprint),
        ((10, 0, 9), KICAD_10_FRONT_0, FootprintZoneFrame::Board),
    ] {
        let name = reference(capture);
        for (tool, arguments) in [
            (
                "set_component_placements",
                json!({ "placements": [
                    { "reference": name, "x": 120.0, "y": 140.0, "rotation": 180.0 }
                ] }),
            ),
            (
                "move_component",
                json!({ "reference": name, "x": 120.0, "y": 140.0 }),
            ),
            (
                "rotate_component",
                json!({ "reference": name, "rotation": 180.0 }),
            ),
        ] {
            let held = served_on(version, &[capture], tool, arguments).await;
            let after = held[0].encode_to_vec();
            assert_ne!(after, capture, "{version:?} {tool}: it moved");
            let (expected, ..) = refresh_in(frame, &after, OSCILLATOR).unwrap();
            assert_eq!(zones(&held[0]), zones(&expected), "{version:?} {tool}");
            if frame == FootprintZoneFrame::Footprint {
                assert_eq!(
                    zones(&held[0]),
                    zones(&decode(capture)),
                    "{version:?} {tool}"
                );
            }
        }
    }
}

/// #1680: a batch turns KiCad 11's footprint at 90° to the pose of the one at
/// 30°, with the rule area KiCad itself holds there; and a footprint placed
/// from the library carries it too.
#[tokio::test]
async fn kicad_11_footprints_carry_the_rule_area_kicad_holds() {
    use serde_json::json;
    let at_30 = decode(KICAD_11_FRONT_30);
    let held = served_on(
        (11, 0, 0),
        &[KICAD_11_BACK_90, KICAD_11_FRONT_90],
        "set_component_placements",
        json!({ "placements": [
            { "reference": "Y2", "x": 90.0, "y": 90.0, "rotation": 0.0 },
            { "reference": "Y3", "x": 120.0, "y": 140.0, "rotation": 30.0 },
        ] }),
    )
    .await;
    assert_eq!(zones(&held[0]), zones(&decode(KICAD_11_BACK_90)));
    assert_eq!(held[1].position, at_30.position);
    assert_eq!(zones(&held[1]), zones(&at_30));

    let held = served_on(
        (11, 0, 0),
        &[],
        "place_component",
        json!({
            "footprint": library_id(&at_30), "reference": "Y4",
            "x": 120.0, "y": 140.0, "rotation": 30.0,
        }),
    )
    .await;
    assert_eq!(zones(&held[0]), zones(&at_30));
}
