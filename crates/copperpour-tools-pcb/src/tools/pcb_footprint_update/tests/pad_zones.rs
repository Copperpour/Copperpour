use super::*;

// ─── #300: pad zone connections and thermal relief settings ─────────────

/// A pad of the clauses `clauses`, read as typed refresh reads one.
fn pad_zone(clauses: &str) -> Result<PadZoneSettings> {
    let source = format!("(pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\") {clauses})");
    PadZoneSettings::of_pad(&copperpour_sexp::parse_sexp(&source).unwrap(), 20260206)
}

#[test]
fn a_pads_zone_connection_and_thermal_clauses_are_read() {
    use kiapi::board::types::ZoneConnectionStyle as Style;
    assert_eq!(pad_zone("").unwrap(), PadZoneSettings::default());
    assert_eq!(
        pad_zone(
            "(zone_connect 2) (thermal_bridge_width 0.5) (thermal_gap 0.3) \
                 (thermal_bridge_angle 45)"
        )
        .unwrap(),
        PadZoneSettings {
            connection: Some(Style::ZcsFull),
            spoke_width: Some(0.5),
            gap: Some(0.3),
            spoke_angle: Some(45.0),
        }
    );
    // KiCad still reads the legacy `thermal_width`.
    assert_eq!(
        pad_zone("(thermal_width 0.4)").unwrap().spoke_width,
        Some(0.4)
    );
    // A clause given twice keeps its last value, as in KiCad's parser.
    let twice = pad_zone(
        "(zone_connect 0) (thermal_bridge_angle 45) (thermal_gap 0.2) \
             (thermal_bridge_width 0.2) (zone_connect 2) (thermal_bridge_angle 90) \
             (thermal_gap 0.3) (thermal_width 0.4)",
    )
    .unwrap();
    assert_eq!(
        twice,
        PadZoneSettings {
            connection: Some(Style::ZcsFull),
            spoke_width: Some(0.4),
            gap: Some(0.3),
            spoke_angle: Some(90.0),
        }
    );
    // Refresh reads each clause in a whole footprint.
    let stock = parse_library_footprint(ISSUE_300_MOUNTING_HOLE_ID, ISSUE_300_MOUNTING_HOLE)
        .unwrap()
        .pad_zones;
    assert_eq!(
        stock,
        [PadZoneSettings {
            connection: Some(Style::ZcsFull),
            ..Default::default()
        }]
    );
    for clause in [
        "(thermal_bridge_width 0.4)",
        "(thermal_width 0.4)",
        "(thermal_gap 0.4)",
        "(thermal_bridge_angle 30)",
    ] {
        let source = ISSUE_300_MOUNTING_HOLE
            .replace("(zone_connect 2)", &format!("(zone_connect 2) {clause}"));
        let library = parse_library_footprint(ISSUE_300_MOUNTING_HOLE_ID, &source)
            .unwrap_or_else(|error| panic!("{clause}: {error:#}"));
        assert_ne!(library.pad_zones, stock, "{clause}");
    }
}

#[test]
fn zone_connect_maps_as_kicad_casts_it() {
    use kiapi::board::types::ZoneConnectionStyle as Style;
    for (value, style) in [
        ("-1", Style::ZcsInherited),
        ("0", Style::ZcsNone),
        ("1", Style::ZcsThermal),
        ("2", Style::ZcsFull),
        ("3", Style::ZcsPthThermal),
    ] {
        assert_eq!(
            pad_zone(&format!("(zone_connect {value})"))
                .unwrap()
                .connection,
            Some(style),
            "{value}"
        );
    }
    for value in ["4", "-2", "2.0", "full"] {
        assert_eq!(
            format!(
                "{:#}",
                pad_zone(&format!("(zone_connect {value})")).unwrap_err()
            ),
            format!("pad zone_connect '{value}' is not a zone connection KiCad defines")
        );
    }
}

#[test]
fn a_malformed_zone_or_thermal_clause_is_refused() {
    for (clauses, message) in [
        (
            "(zone_connect)",
            "pad clause 'zone_connect' must hold exactly one number",
        ),
        (
            "(zone_connect 1 2)",
            "pad clause 'zone_connect' must hold exactly one number",
        ),
        (
            "(thermal_gap x)",
            "pad clause 'thermal_gap' has an invalid value 'x'",
        ),
        (
            "(thermal_bridge_angle inf)",
            "pad clause 'thermal_bridge_angle' has an invalid value 'inf'",
        ),
        (
            "(thermal_bridge_width (0.5))",
            "pad clause 'thermal_bridge_width' must hold exactly one number",
        ),
    ] {
        assert_eq!(
            format!("{:#}", pad_zone(clauses).unwrap_err()),
            message,
            "{clauses}"
        );
    }
    // A whole footprint with one is refused before anything is built.
    let source = ISSUE_300_MOUNTING_HOLE.replace("(zone_connect 2)", "(zone_connect 7)");
    assert_ne!(source, ISSUE_300_MOUNTING_HOLE, "the edit must land");
    let plan = plan_on(&kicad(10, 0, 8), ISSUE_300_MOUNTING_HOLE_ID, &source);
    assert_eq!(plan.status, PlanStatus::Noop);
    assert!(plan.prepared_items.is_empty());
    assert_eq!(
        plan.skipped_footprints.len(),
        1,
        "{:?}",
        plan.skipped_footprints
    );
    assert_eq!(
        plan.skipped_footprints[0].code,
        "unsupported_library_footprint"
    );
    assert!(
        plan.skipped_footprints[0]
            .message
            .contains("pad zone_connect '7' is not a zone connection KiCad defines"),
        "{}",
        plan.skipped_footprints[0].message
    );
}

#[test]
fn a_built_pad_always_carries_its_spoke_angle() {
    use kiapi::board::types::{PadStackShape, ZoneConnectionStyle as Style};
    let settings = |zone: PadZoneSettings, shape: PadStackShape| {
        let settings =
            zone.zone_connection_settings(shape as i32, PadStackShape::PssUnknown as i32);
        let spokes = settings.thermal_spokes.unwrap();
        (
            settings.zone_connection,
            spokes.angle.map(|angle| angle.value_degrees),
            spokes.width.map(|width| width.value_nm),
            spokes.gap.map(|gap| gap.value_nm),
        )
    };
    let inherited = Style::ZcsInherited as i32;
    // Without clauses: inherited, and the shape's default angle.
    for (shape, angle) in [
        (PadStackShape::PssCircle, 45.0),
        (PadStackShape::PssRectangle, 90.0),
        (PadStackShape::PssOval, 90.0),
        (PadStackShape::PssRoundrect, 90.0),
    ] {
        assert_eq!(
            settings(PadZoneSettings::default(), shape),
            (inherited, Some(angle), None, None),
            "{shape:?}"
        );
    }
    // A custom pad's default follows its anchor, as KiCad's parser reads
    // a file without the angle (#679).
    for (anchor, angle) in [
        (PadStackShape::PssCircle, 45.0),
        (PadStackShape::PssRectangle, 90.0),
    ] {
        let settings = PadZoneSettings::default()
            .zone_connection_settings(PadStackShape::PssCustom as i32, anchor as i32);
        assert_eq!(
            settings
                .thermal_spokes
                .unwrap()
                .angle
                .map(|a| a.value_degrees),
            Some(angle),
            "custom pad with a {anchor:?} anchor"
        );
    }
    // A connection alone still sends the default angle: KiCad would
    // otherwise keep its pad stack constructor's 45°.
    let full = PadZoneSettings {
        connection: Some(Style::ZcsFull),
        ..Default::default()
    };
    assert_eq!(
        settings(full, PadStackShape::PssRectangle),
        (Style::ZcsFull as i32, Some(90.0), None, None)
    );
    let all = PadZoneSettings {
        connection: Some(Style::ZcsNone),
        spoke_width: Some(0.5),
        gap: Some(0.25),
        spoke_angle: Some(45.0),
    };
    assert_eq!(
        settings(all, PadStackShape::PssRoundrect),
        (
            Style::ZcsNone as i32,
            Some(45.0),
            Some(500_000),
            Some(250_000)
        )
    );
}

/// Up to format 20211014 KiCad gives every custom pad without an angle 90°
/// (`pad_clearance_thermal_kicad10.README.md`), so that is what is sent.
#[test]
fn a_custom_pads_default_spoke_angle_follows_its_file_version() {
    use kiapi::board::types::PadStackShape;
    let sent = |shape: &str, clauses: &str, version: u32| {
        let source =
            format!("(pad \"1\" smd {shape} (at 0 0) (size 1 1) (layers \"F.Cu\") {clauses})");
        let pad = copperpour_sexp::parse_sexp(&source).unwrap();
        let stack_shape = match shape {
            "custom" => PadStackShape::PssCustom,
            _ => PadStackShape::PssCircle,
        };
        PadZoneSettings::of_pad(&pad, version)
            .unwrap()
            .zone_connection_settings(stack_shape as i32, PadStackShape::PssCircle as i32)
            .thermal_spokes
            .unwrap()
            .angle
            .unwrap()
            .value_degrees
    };
    for clauses in ["", "(options (clearance outline) (anchor circle))"] {
        assert_eq!(sent("custom", clauses, 20211014), 90.0, "{clauses}");
        assert_eq!(sent("custom", clauses, 20211015), 45.0, "{clauses}");
    }
    // A stated angle, and any other shape's default, hold in every format.
    assert_eq!(sent("custom", "(thermal_bridge_angle 45)", 20211014), 45.0);
    assert_eq!(sent("circle", "", 20211014), 45.0);
}

const ISSUE_300_MOUNTING_HOLE_ID: &str = "MountingHole:MountingHole_2.2mm_M2_DIN965_Pad";

/// KiCad's report of `reference`, the update `source` builds for it, and
/// the domains the plan reports.
fn issue_300_refresh(
    reference: &str,
    source: &str,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
) {
    issue_300_refresh_of(issue_300_capture(reference), source)
}

/// `instance`'s pads as (number, copper shape, zone settings), in order.
fn zone_settings(
    instance: &kiapi::board::types::FootprintInstance,
) -> Vec<(
    String,
    i32,
    Option<kiapi::board::types::ZoneConnectionSettings>,
)> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| {
            let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            let stack = pad.pad_stack.unwrap();
            (
                pad.number,
                stack.copper_layers[0].shape,
                stack.zone_settings,
            )
        })
        .collect()
}

#[test]
fn kicad_reports_each_pads_zone_settings_as_refresh_builds_them() {
    use kiapi::board::types::{PadStackShape, ZoneConnectionStyle as Style};
    let mut seen = BTreeSet::new();
    for ((nickname, entry, source), (reference, _)) in
        ISSUE_300_LIBRARIES.iter().zip(ISSUE_300_CAPTURES)
    {
        let current = issue_300_capture(reference);
        let id = current.definition.as_ref().unwrap().id.clone().unwrap();
        assert_eq!(
            (id.library_nickname.as_str(), id.entry_name.as_str()),
            (*nickname, *entry)
        );
        let root = copperpour_sexp::parse_sexp(source).unwrap();
        let library = root
            .find_all("pad")
            .into_iter()
            .map(|pad| {
                (
                    pad.get(1)
                        .and_then(copperpour_sexp::SexpNode::as_str)
                        .unwrap(),
                    PadZoneSettings::of_pad(pad, 20260206).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let reported = zone_settings(&current);
        assert_eq!(library.len(), reported.len(), "{reference}");
        // KiCad reports the pads in the library's order.
        for ((number, zone), (reported_number, shape, settings)) in
            library.into_iter().zip(reported)
        {
            assert_eq!(number, reported_number, "{reference}");
            // Custom pads use the anchor shape to select their default,
            // which this helper does not read.
            if shape == PadStackShape::PssCustom as i32 {
                continue;
            }
            assert_eq!(
                Some(zone.zone_connection_settings(shape, PadStackShape::PssUnknown as i32)),
                settings,
                "{reference} pad {number}"
            );
            let settings = settings.unwrap();
            let spokes = settings.thermal_spokes.unwrap();
            seen.insert(format!(
                "{:?} {:?} {}{}{}",
                Style::try_from(settings.zone_connection).unwrap(),
                PadStackShape::try_from(shape).unwrap(),
                spokes.angle.unwrap().value_degrees,
                if zone.spoke_angle.is_some() {
                    " set"
                } else {
                    ""
                },
                if spokes.width.is_some() { " width" } else { "" },
            ));
        }
    }
    // Between them, the captures cover every connection the stock
    // library sets, both default angles, both angles set away from the
    // default, and a spoke width.
    for expected in [
        "ZcsFull PssCircle 45",
        "ZcsNone PssRectangle 90",
        "ZcsThermal PssCircle 45",
        "ZcsInherited PssCircle 45",
        "ZcsInherited PssRoundrect 90",
        "ZcsInherited PssCircle 90 set",
        "ZcsInherited PssRoundrect 45 set",
        "ZcsFull PssRoundrect 45 set",
        "ZcsInherited PssRoundrect 90 width",
    ] {
        assert!(seen.contains(expected), "{expected} not in {seen:?}");
    }
}

#[test]
fn stock_footprints_with_pad_zone_settings_match_their_library() {
    for ((_, _, source), (reference, _)) in
        ISSUE_300_LIBRARIES.iter().zip(ISSUE_300_CAPTURES).take(5)
    {
        let (current, updated, changed) = issue_300_refresh(reference, source);
        assert!(changed.is_empty(), "{reference}: {changed:?}");
        // What the update sends is what KiCad reported, not just equal
        // after normalizing.
        assert_eq!(
            zone_settings(&updated),
            zone_settings(&current),
            "{reference}"
        );
    }
}

#[test]
fn a_pad_reported_without_zone_settings_compares_as_kicad_reads_one() {
    // `reference`'s report with the zone settings removed from each pad
    // whose library settings `strip` picks, and how many it removed.
    let without = |reference: &str, source: &str, strip: &dyn Fn(&PadZoneSettings) -> bool| {
        let mut current = issue_300_capture(reference);
        let root = copperpour_sexp::parse_sexp(source).unwrap();
        let mut library = root
            .find_all("pad")
            .into_iter()
            .map(|pad| PadZoneSettings::of_pad(pad, 20260206).unwrap());
        let mut removed = 0;
        for item in &mut current.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.Pad") {
                let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
                if strip(&library.next().unwrap()) {
                    pad.pad_stack.as_mut().unwrap().zone_settings = None;
                    item.value = pad.encode_to_vec();
                    removed += 1;
                }
            }
        }
        (current, removed)
    };
    let unset = |zone: &PadZoneSettings| *zone == PadZoneSettings::default();
    // KiCad 10 always reports them, but reads a pad without them as
    // inherited at its shape's default angle (`PADSTACK::Deserialize`):
    // U2's rounded rectangles at 90°, its round vias and U3's round pads
    // at 45°.
    for (reference, source, pads) in [("U2", ISSUE_300_WSON6, 10), ("U3", ISSUE_300_OMRON, 3)] {
        let (current, removed) = without(reference, source, &unset);
        assert_eq!(removed, pads, "{reference}");
        let (_, _, changed) = issue_300_refresh_of(current, source);
        assert!(changed.is_empty(), "{reference}: {changed:?}");
    }
    // U3's pad set to 90° isn't at its default.
    let (current, removed) = without("U3", ISSUE_300_OMRON, &|_| true);
    assert_eq!(removed, 4);
    let (_, _, changed) = issue_300_refresh_of(current, ISSUE_300_OMRON);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
}

#[test]
fn a_changed_zone_connection_plans_pads() {
    let thermal = ISSUE_300_MOUNTING_HOLE.replace("(zone_connect 2)", "(zone_connect 1)");
    assert_ne!(thermal, ISSUE_300_MOUNTING_HOLE, "the edit must land");
    let (_, updated, changed) = issue_300_refresh("U1", &thermal);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
    assert_eq!(
        zone_settings(&updated)[0].2.unwrap().zone_connection,
        kiapi::board::types::ZoneConnectionStyle::ZcsThermal as i32
    );
    let removed = ISSUE_300_MOUNTING_HOLE.replace("(zone_connect 2)", "");
    let (_, _, changed) = issue_300_refresh("U1", &removed);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
}

#[test]
fn a_changed_thermal_setting_plans_pads() {
    // U3's round pad set to 90°, back at its default 45°.
    let default = ISSUE_300_OMRON.replace("(thermal_bridge_angle 90)", "");
    assert_ne!(default, ISSUE_300_OMRON, "the edit must land");
    let (_, _, changed) = issue_300_refresh("U3", &default);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
    // U4's rounded rectangles set to 45°, at another angle.
    let turned = ISSUE_300_HARWIN.replace("(thermal_bridge_angle 45)", "(thermal_bridge_angle 30)");
    let (_, _, changed) = issue_300_refresh("U4", &turned);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]));
    // A spoke width or gap the board copy doesn't have.
    for clause in ["(thermal_bridge_width 0.4)", "(thermal_gap 0.4)"] {
        let added = ISSUE_300_MOUNTING_HOLE
            .replace("(zone_connect 2)", &format!("(zone_connect 2) {clause}"));
        let (_, _, changed) = issue_300_refresh("U1", &added);
        assert_eq!(changed, BTreeSet::from([ChangedDomain::Pads]), "{clause}");
    }
}

/// A dry run of the `references` captures on a KiCad of `version`.
async fn issue_300_served_dry_run(
    version: (u32, u32, u32),
    references: &[&str],
) -> serde_json::Value {
    // The mock answers a 2-layer stack, as KiCad did for this board. Its
    // answer was byte for byte the #283 board's.
    let enabled_layers = kiapi::board::commands::BoardEnabledLayersResponse::decode(
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/issue_283_enabled_layers.ipc.bin"
        )
        .as_slice(),
    )
    .unwrap();
    assert_eq!(enabled_layers.copper_layer_count, 2);
    let (_temp, board) = libraries_project(&ISSUE_300_LIBRARIES);
    let footprints = ISSUE_300_CAPTURES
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
async fn served_dry_run_of_stock_footprints_with_pad_zone_settings_is_noop() {
    let body = issue_300_served_dry_run((10, 0, 8), &["U1", "U2", "U3", "U4", "U5"]).await;
    assert_eq!(body["status"], "noop", "{body}");
    assert_eq!(body["coverage"]["unchanged"]["planned"], 5, "{body}");
}

#[tokio::test]
async fn served_dry_run_on_kicad_10_0_6_reads_pad_zone_settings_too() {
    // No version gate: KiCad 10.0.0's API already carries them. U2 is
    // left out: its heatsink pads need 10.0.7 (#283).
    let body = issue_300_served_dry_run((10, 0, 6), &["U1", "U3", "U4", "U5"]).await;
    assert_eq!(body["status"], "noop", "{body}");
    assert_eq!(body["coverage"]["unchanged"]["planned"], 4, "{body}");
}
