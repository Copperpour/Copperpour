use super::*;

/// KiCad 10.0.8's own placement of stock footprints with custom pads
/// (`custom_pads_ipc.README.md`), and KiCad's resave of each library
/// footprint. Two captures are left out because the refresh does not take
/// their footprints for other reasons: the microSD connector's rule areas
/// and the fiducial's pad mask margin. The SFH2201 is the rect-anchored one.
const CUSTOM_PAD_CAPTURES: [(&[u8], &str); 5] = [
    (
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/custom_pads_vqfn20_0_ipc.bin"
        ),
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/pad_primitives_vqfn20_kicad10.kicad_mod"
        ),
    ),
    (
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/custom_pads_vqfn20_90_ipc.bin"
        ),
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/pad_primitives_vqfn20_kicad10.kicad_mod"
        ),
    ),
    (
        include_bytes!("../../../../../copperpour-core/tests/fixtures/custom_pads_wuerth_ipc.bin"),
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/pad_primitives_wuerth_kicad10.kicad_mod"
        ),
    ),
    (
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_0_ipc.bin"
        ),
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_kicad10.kicad_mod"
        ),
    ),
    (
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_270_ipc.bin"
        ),
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_kicad10.kicad_mod"
        ),
    ),
];

/// A refresh of KiCad's placed footprint `capture` from `source`.
fn custom_pads_refresh(
    capture: &[u8],
    source: &str,
) -> Result<(
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
)> {
    let current = kiapi::board::types::FootprintInstance::decode(capture).unwrap();
    let id = current.definition.as_ref().unwrap().id.as_ref().unwrap();
    let library_id = format!("{}:{}", id.library_nickname, id.entry_name);
    let library = parse_library_footprint(&library_id, source)?;
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )?;
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    Ok((current, updated, prepared.changed_domains))
}

/// Each custom pad's copper layer, without what KiCad assigns itself and
/// without the rounding and chamfer ratios, which mean nothing for a
/// custom pad (KiCad reports its defaults there).
fn custom_layers(
    footprint: &kiapi::board::types::FootprintInstance,
) -> Vec<(String, kiapi::board::types::PadStackLayer)> {
    footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
        .filter_map(|pad| {
            let mut layer = pad.pad_stack?.copper_layers.first()?.clone();
            (layer.shape == kiapi::board::types::PadStackShape::PssCustom as i32).then(|| {
                layer.corner_rounding_ratio = 0.0;
                layer.chamfer_ratio = 0.0;
                layer.chamfered_corners = None;
                for shape in &mut layer.custom_shapes {
                    shape.id = None;
                    shape.parent = None;
                    shape.net = None;
                }
                (pad.number, layer)
            })
        })
        .collect()
}

/// A footprint KiCad placed from its library, with custom pads, plans no
/// change: at 0° and 90°, with circle and rect anchors and every primitive
/// type (#679). The update carries KiCad's own custom pads, not just ones
/// equal after normalizing.
#[test]
fn kicad_placed_custom_pads_match_their_library() {
    for (capture, source) in CUSTOM_PAD_CAPTURES {
        let (current, updated, changed) = custom_pads_refresh(capture, source).unwrap();
        let reference = field_text(current.reference_field.as_ref());
        assert!(changed.is_empty(), "{reference:?}: {changed:?}");
        assert!(!custom_layers(&current).is_empty(), "{reference:?}");
        assert_eq!(
            custom_layers(&updated),
            custom_layers(&current),
            "{reference:?}"
        );
    }
}

/// In a file of format 20211014 KiCad gives the VQFN-20's custom pads 90°
/// (`custom_pads_vqfn20_kicad6.README.md`): a board that holds 45° is
/// refreshed to it, and one that holds 90° has nothing to refresh. KiCad 6's
/// own file has a `tedit`, which the refresh does not take, so this is
/// KiCad 10's resave with the older version.
#[test]
fn an_older_custom_pad_is_compared_at_its_file_versions_spoke_angle() {
    let (capture, source) = CUSTOM_PAD_CAPTURES[0];
    let older = source.replace("(version 20260206)", "(version 20211014)");
    assert_ne!(older, source);
    let (_, updated, changed) = custom_pads_refresh(capture, &older).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));

    let mut angles = Vec::new();
    for item in &updated.definition.as_ref().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            let stack = pad.pad_stack.unwrap();
            if stack.copper_layers[0].shape == kiapi::board::types::PadStackShape::PssCustom as i32
            {
                let spokes = stack.zone_settings.unwrap().thermal_spokes.unwrap();
                angles.push(spokes.angle.unwrap().value_degrees);
            }
        }
    }
    assert_eq!(angles, [90.0; 8]);
    let (_, _, changed) = custom_pads_refresh(&updated.encode_to_vec(), &older).unwrap();
    assert_eq!(changed, BTreeSet::new());
}

/// The planner before #1764 compared an older file's custom pads at 45°, so a
/// revision from it cannot authorize the change to 90°.
#[tokio::test]
async fn a_refresh_refuses_a_plan_revision_from_before_the_older_spoke_angle() {
    // `footprint-refresh-plan-v5` returned this revision for these inputs.
    let v5_revision = "5f867f15ec0a721aee51c82c6c7d1a4f7e3cb7d9ad89c25d8e3c40a53ef99128";
    let (capture, source) = CUSTOM_PAD_CAPTURES[0];
    let older = source.replace("(version 20260206)", "(version 20211014)");
    let current = kiapi::board::types::FootprintInstance::decode(capture).unwrap();
    let id = current.definition.as_ref().unwrap().id.as_ref().unwrap();
    let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, &older);
    let mock = spawn_planner_mock_keeping(
        &board,
        vec![prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
            value: capture.to_vec(),
        }],
        false,
        true,
    );
    let handler = served(mock.kicad.address()).await;
    let fresh = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(fresh["status"], "ready", "{fresh}");
    assert_ne!(fresh["plan_revision"], v5_revision);
    let refused = served_call(
        &handler,
        serde_json::json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": v5_revision,
        }),
    )
    .await;
    let refused = result_json(&refused);
    assert_eq!(refused["status"], "conflict", "{refused}");
    assert_eq!(
        refused["diagnostics"][0]["code"], "stale_plan_revision",
        "{refused}"
    );
    assert_eq!(mock.capture.lock().unwrap().begin_count, 0);
}

/// A library pad whose primitives or anchor changed plans `pads`, and the
/// update carries the library's new shape.
#[test]
fn a_changed_custom_pad_plans_pads() {
    let (capture, source) = CUSTOM_PAD_CAPTURES[0];
    let moved = source.replacen("(xy -0.375 -0.075)", "(xy -0.4 -0.075)", 1);
    let (_, updated, changed) = custom_pads_refresh(capture, &moved).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
    let (number, layer) = &custom_layers(&updated)[0];
    assert_eq!(number, "1");
    let shape = layer.custom_shapes[0].shape.as_ref().unwrap();
    let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(polygons)) =
        shape.geometry.as_ref()
    else {
        panic!("pad 1's primitive is a polygon");
    };
    let first = &polygons.polygons[0].outline.as_ref().unwrap().nodes[0];
    assert_eq!(
        first.geometry,
        Some(kiapi::common::types::poly_line_node::Geometry::Point(
            copperpour_ipc::builders::vec2(-0.4, -0.075)
        ))
    );

    // KiCad's default spoke angle follows the anchor, 45° for a circle and
    // 90° for a rect (`default_thermal_spoke_angle`), so pad 1 states its
    // 45° first: the anchor is then the only difference the plan can see.
    assert_eq!(source.matches("(at -1.45 -0.9)").count(), 1);
    let angled = source.replacen(
        "(at -1.45 -0.9)",
        "(at -1.45 -0.9) (thermal_bridge_angle 45)",
        1,
    );
    let (_, _, changed) = custom_pads_refresh(capture, &angled).unwrap();
    assert_eq!(changed, BTreeSet::new());
    let anchor = angled.replacen("(anchor circle)", "(anchor rect)", 1);
    let (_, _, changed) = custom_pads_refresh(capture, &anchor).unwrap();
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
}

/// A library custom pad with `(clearance convexhull)` is refused with the
/// pad named, as placement refuses it.
#[test]
fn the_refresh_refuses_a_convexhull_custom_pad_by_name() {
    let (capture, source) = CUSTOM_PAD_CAPTURES[0];
    let convexhull = source.replace("(clearance outline)", "(clearance convexhull)");
    let error = custom_pads_refresh(capture, &convexhull)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("custom pad '1'") && error.contains("convexhull"),
        "{error}"
    );
}

/// U1 as KiCad 10.0.8 reported it after refresh applied it (#320).
/// Provenance is in `issue_283_ipc.README.md`.
const ISSUE_320_U1_AFTER_REFRESH: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_320_u1_after_refresh.ipc.bin"
);

/// The node count of each polygon outline in `instance`.
fn outline_node_counts(instance: &kiapi::board::types::FootprintInstance) -> Vec<usize> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| {
            item.type_url
                .ends_with("kiapi.board.types.BoardGraphicShape")
        })
        .filter_map(|item| {
            let shape =
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap();
            match shape.shape?.geometry? {
                kiapi::common::types::graphic_shape::Geometry::Polygon(polyset) => {
                    Some(polyset.polygons[0].outline.as_ref().unwrap().nodes.len())
                }
                _ => None,
            }
        })
        .collect()
}

/// #1288: the library's pin-1 triangle lists four points, the last equal to
/// the first. KiCad reports all four for the footprint loaded from the file,
/// and three once it has stored a refresh that sent the triangle closed
/// (before #949). KiCad's parity check counts the vertices first
/// (`shapeNeedsUpdate`), so it reports the second as
/// `lib_footprint_mismatch`, and the refresh plans it as a graphics change.
#[test]
fn a_closed_outline_that_lost_its_repeated_vertex_is_a_graphics_change() {
    let loaded = issue_283_capture("U1");
    let applied =
        kiapi::board::types::FootprintInstance::decode(ISSUE_320_U1_AFTER_REFRESH).unwrap();
    assert_eq!(outline_node_counts(&loaded), [4]);
    assert_eq!(outline_node_counts(&applied), [3]);
    let library = parse_library_footprint(ISSUE_283_DFN14_ID, ISSUE_283_DFN14).unwrap();
    let changed = |current| {
        build_updated_instance(
            current,
            &library,
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap()
        .changed_domains
    };
    assert_eq!(changed(&loaded), BTreeSet::new());
    assert_eq!(changed(&applied), BTreeSet::from([ChangedDomain::Graphics]));
    // What the refresh sends is not planned again: the triangle goes out open
    // with all four points, and KiCad holds it so.
    let sent = build_updated_instance(
        &applied,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let sent = kiapi::board::types::FootprintInstance::decode(sent.item.value.as_slice()).unwrap();
    assert_eq!(outline_node_counts(&sent), [4]);
    assert_eq!(changed(&sent), BTreeSet::new());
}

fn fab_properties(instance: &kiapi::board::types::FootprintInstance) -> Vec<(String, i32)> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| {
            let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            (pad.number, pad.fab_property)
        })
        .collect()
}

/// `instance`'s reference points as (layer, x nm, y nm, size nm).
fn reference_points(
    instance: &kiapi::board::types::FootprintInstance,
) -> Vec<(i32, i64, i64, i64)> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.ReferencePoint"))
        .map(|item| {
            let point = kiapi::board::types::ReferencePoint::decode(item.value.as_slice()).unwrap();
            let position = point.position.unwrap();
            (
                point.layer,
                position.x_nm,
                position.y_nm,
                point.size.unwrap().value_nm,
            )
        })
        .collect()
}

#[test]
fn stock_footprints_with_a_pad_property_or_a_point_match_their_library() {
    let heatsink = kiapi::board::types::PadFabricationProperty::PfpHeatsink as i32;
    let none = kiapi::board::types::PadFabricationProperty::PfpNone as i32;
    for (reference, source) in [
        ("U1", ISSUE_283_DFN14),
        ("U2", ISSUE_283_DIP8),
        ("U3", ISSUE_283_DIP8),
    ] {
        let (current, updated, changed) = issue_283_refresh(reference, source);
        assert!(changed.is_empty(), "{reference}: {changed:?}");
        // What the update sends is what KiCad reported, not just equal
        // after normalizing.
        assert_eq!(
            fab_properties(&updated),
            fab_properties(&current),
            "{reference}"
        );
        assert_eq!(
            reference_points(&updated),
            reference_points(&current),
            "{reference}"
        );
    }
    let (current, _, _) = issue_283_refresh("U1", ISSUE_283_DFN14);
    let properties = fab_properties(&current);
    assert_eq!(
        properties
            .iter()
            .filter(|(_, property)| *property == heatsink)
            .count(),
        8
    );
    // Only pad 15's thermal vias carry it; every other pad reads none.
    assert!(properties.iter().all(|(number, property)| {
        *property == none || (*property == heatsink && number == "15")
    }));
    for reference in ["U2", "U3"] {
        assert_eq!(
            reference_points(&issue_283_capture(reference)).len(),
            1,
            "{reference}"
        );
    }
}

#[test]
fn a_changed_pad_property_plans_pads() {
    let bga = ISSUE_283_DFN14.replace("pad_prop_heatsink", "pad_prop_bga");
    let (_, updated, changed) = issue_283_refresh("U1", &bga);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
    let bga_pads = fab_properties(&updated)
        .into_iter()
        .filter(|(_, property)| {
            *property == kiapi::board::types::PadFabricationProperty::PfpBga as i32
        })
        .count();
    assert_eq!(bga_pads, 8);

    let removed = ISSUE_283_DFN14.replace("(property pad_prop_heatsink)", "");
    let (_, _, changed) = issue_283_refresh("U1", &removed);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
}

#[test]
fn a_moved_point_plans_graphics_at_its_place_on_either_side() {
    let moved = ISSUE_283_DIP8.replace("(point\n\t\t(at 3.81 3.81)", "(point\n\t\t(at 3.81 3)");
    assert_ne!(moved, ISSUE_283_DIP8, "the edit must land");
    let f_fab = kiapi::board::types::BoardLayer::BlFFab as i32;
    let b_fab = kiapi::board::types::BoardLayer::BlBFab as i32;
    // U2 at (125, 95), 0°: the point is (3.81, 3) from the anchor.
    let (_, updated, changed) = issue_283_refresh("U2", &moved);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Graphics]));
    assert_eq!(
        reference_points(&updated),
        vec![(f_fab, 128_810_000, 98_000_000, 1_270_000)]
    );
    // U3 at (145, 95), 90°, on the back: mirrored to (3.81, -3), then
    // turned to (-3, -3.81).
    let (_, updated, _) = issue_283_refresh("U3", &moved);
    assert_eq!(
        reference_points(&updated),
        vec![(b_fab, 142_000_000, 91_190_000, 1_270_000)]
    );
}

#[test]
fn a_point_only_one_side_has_plans_graphics() {
    // The library without its point, against a board copy that has one.
    let start = ISSUE_283_DIP8.find("\t(point\n").unwrap();
    let end = start + ISSUE_283_DIP8[start..].find("\n\t)\n").unwrap() + "\n\t)\n".len();
    let without = format!("{}{}", &ISSUE_283_DIP8[..start], &ISSUE_283_DIP8[end..]);
    assert!(!without.contains("(point"));
    let (_, updated, changed) = issue_283_refresh("U2", &without);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Graphics]));
    assert!(reference_points(&updated).is_empty());
}

/// A dry run of the `references` captures on a KiCad of `version`.
async fn issue_283_served_dry_run(
    version: (u32, u32, u32),
    references: &[&str],
) -> serde_json::Value {
    // The mock answers a 2-layer stack, as KiCad did for this board.
    let enabled_layers = kiapi::board::commands::BoardEnabledLayersResponse::decode(
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/issue_283_enabled_layers.ipc.bin"
        )
        .as_slice(),
    )
    .unwrap();
    assert_eq!(enabled_layers.copper_layer_count, 2);
    let (_temp, board) = libraries_project(&ISSUE_283_LIBRARIES);
    let footprints = ISSUE_283_CAPTURES
        .iter()
        .filter(|(reference, _)| references.contains(reference))
        .map(|(_, bytes)| prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
            value: bytes.to_vec(),
        })
        .collect();
    let mock = spawn_planner_mock_on(&board, footprints, false, true, version);
    let handler = served(mock.kicad.address()).await;
    let body = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
    body
}

#[tokio::test]
async fn served_dry_run_of_stock_footprints_with_a_pad_property_or_a_point_is_noop() {
    let body = issue_283_served_dry_run((10, 0, 8), &["U1", "U2", "U3"]).await;
    assert_eq!(body["status"], "noop", "{body}");
    assert_eq!(body["coverage"]["unchanged"]["planned"], 3, "{body}");
}

#[tokio::test]
async fn served_dry_run_on_kicad_10_0_6_refuses_them_naming_10_0_7() {
    let body = issue_283_served_dry_run((10, 0, 6), &["U1", "U2", "U3"]).await;
    assert_eq!(body["status"], "noop", "{body}");
    let diagnostics = body["skipped_footprints"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 3, "{body}");
    for diagnostic in diagnostics {
        assert_eq!(
            diagnostic["code"], "unsupported_library_footprint",
            "{body}"
        );
        let message = diagnostic["message"].as_str().unwrap();
        assert!(
            message.contains("only from KiCad 10.0.7; this KiCad is 10.0.6"),
            "{message}"
        );
    }
}

/// Each custom pad polygon outline of `instance`, mutably.
fn custom_outlines(
    instance: &mut kiapi::board::types::FootprintInstance,
    mut edit: impl FnMut(&mut kiapi::common::types::PolyLine),
) -> usize {
    let mut outlines = 0;
    for item in &mut instance.definition.as_mut().unwrap().items {
        if !item.type_url.ends_with("kiapi.board.types.Pad") {
            continue;
        }
        let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
        for layer in &mut pad.pad_stack.as_mut().unwrap().copper_layers {
            for shape in &mut layer.custom_shapes {
                if let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) = shape
                    .shape
                    .as_mut()
                    .and_then(|shape| shape.geometry.as_mut())
                {
                    for polygon in &mut set.polygons {
                        edit(polygon.outline.as_mut().unwrap());
                        outlines += 1;
                    }
                }
            }
        }
        item.value = pad.encode_to_vec();
    }
    outlines
}

/// A revision the planner before #1288 returned for U1 as KiCad holds it
/// after an earlier refresh: three triangle points, planned `noop`. The same
/// inputs now plan a `graphics` change, so that revision cannot authorize it.
#[tokio::test]
async fn a_refresh_refuses_a_plan_revision_from_before_the_closing_point_counted() {
    // `footprint-refresh-plan-v2`'s revision for these same inputs: this
    // test's dry run with the tag set back to v2 returns it. The revision
    // hashes only the inputs, so the planner before #1288 returned it too.
    let old_revision = "c2de5c32ddeda90f72d4937739633166a1c6d589f57031ce2b2dd851eb50621e";
    let (nickname, entry) = ISSUE_283_DFN14_ID.split_once(':').unwrap();
    let (_temp, board) = library_project(nickname, entry, ISSUE_283_DFN14);
    let mock = spawn_planner_mock_keeping(
        &board,
        vec![prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
            value: ISSUE_320_U1_AFTER_REFRESH.to_vec(),
        }],
        false,
        true,
    );
    let handler = served(mock.kicad.address()).await;
    let fresh = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(fresh["status"], "ready", "{fresh}");
    assert_eq!(
        fresh["changes"][0]["changed_domains"],
        serde_json::json!(["graphics"])
    );
    assert_ne!(fresh["plan_revision"], old_revision);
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
    assert_eq!(body["outcome"]["status"], "failed", "{body}");
    assert_eq!(
        body["diagnostics"][0]["code"], "stale_plan_revision",
        "{body}"
    );
    {
        let capture = mock.capture.lock().unwrap();
        assert_eq!(capture.begin_count, 0);
        assert!(capture.update_batches.is_empty());
    }
    let applied = served_call(
        &handler,
        serde_json::json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": fresh["plan_revision"],
        }),
    )
    .await;
    let result = result_json(&applied);
    assert!(!applied.is_error, "{result}");
    assert_eq!(result["status"], "applied", "{result}");
}

/// KiCad 10.0.8's U1, the stock VQFN-29, from a board placed before #1216 and
/// saved with its custom pad polygons at 156 of 157 points, as KiCad loads it
/// (`custom_pad_vqfn29_ipc.README.md`).
const VQFN29_156_POINTS: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/custom_pad_vqfn29_156_points_ipc.bin"
);

/// The same U1 after this refresh replaced it, saved and reopened.
const VQFN29_REFRESHED: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/custom_pad_vqfn29_refreshed_ipc.bin"
);

/// #1216: a custom pad polygon that repeats its first point plans no change
/// in either form KiCad reports it with all 157 points: sent open, as the
/// refresh and placement send it, and as KiCad holds it after the refreshed
/// board is saved and reopened (`VQFN29_REFRESHED`). With 156, as KiCad holds
/// a footprint placed before #1216 (`VQFN29_156_POINTS`), it is a change, as
/// KiCad's parity check counts the vertices first (`primitiveNeedsUpdate`,
/// #1288); KiCad's own `FootprintNeedsUpdate` agrees on both captures
/// (`custom_pad_vqfn29_ipc.README.md`).
#[test]
fn a_custom_pad_polygon_matches_the_library_only_with_its_repeated_point() {
    const VQFN29_ID: &str = "Package_DFN_QFN:Texas_RQM0029A_VQFN-29_4x4mm_P0.4mm";
    const VQFN29: &str = include_str!(
        "../../../../../copperpour-core/tests/fixtures/pad_primitives_vqfn29_kicad10.kicad_mod"
    );
    // A placed footprint to refresh from the VQFN-29: KiCad's VQFN-20
    // capture under the VQFN-29's library id, so the update is the VQFN-29
    // as the refresh sends it.
    let (capture, _) = CUSTOM_PAD_CAPTURES[0];
    let mut seed = kiapi::board::types::FootprintInstance::decode(capture).unwrap();
    let id = seed.definition.as_mut().unwrap().id.as_mut().unwrap();
    let (nickname, entry) = VQFN29_ID.split_once(':').unwrap();
    id.library_nickname = nickname.to_string();
    id.entry_name = entry.to_string();
    let library = parse_library_footprint(VQFN29_ID, VQFN29).unwrap();
    let refresh = |current: &kiapi::board::types::FootprintInstance| {
        build_updated_instance(
            current,
            &library,
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap()
    };
    let sent = kiapi::board::types::FootprintInstance::decode(refresh(&seed).item.value.as_slice())
        .unwrap();
    let mut open = sent.clone();
    assert_eq!(
        custom_outlines(&mut open, |outline| {
            assert!(!outline.closed);
            assert_eq!(outline.nodes.len(), 157);
        }),
        4
    );
    let mut reopened = kiapi::board::types::FootprintInstance::decode(VQFN29_REFRESHED).unwrap();
    assert_eq!(
        custom_outlines(&mut reopened, |outline| assert_eq!(
            outline.nodes.len(),
            157
        )),
        4
    );
    let mut before = kiapi::board::types::FootprintInstance::decode(VQFN29_156_POINTS).unwrap();
    assert_eq!(
        custom_outlines(&mut before, |outline| assert_eq!(outline.nodes.len(), 156)),
        4
    );
    for (state, current) in [("sent", &open), ("reopened", &reopened)] {
        let changed = refresh(current).changed_domains;
        assert!(changed.is_empty(), "{state}: {changed:?}");
    }
    assert_eq!(
        refresh(&before).changed_domains,
        BTreeSet::from([ChangedDomain::Pads])
    );
}
