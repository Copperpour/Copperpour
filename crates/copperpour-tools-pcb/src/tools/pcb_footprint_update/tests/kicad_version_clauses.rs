use super::*;

#[test]
fn a_library_pads_fabrication_properties_are_read() {
    let library = parse_library_footprint(ISSUE_283_DFN14_ID, ISSUE_283_DFN14).unwrap();
    assert_eq!(library.pads.len(), 33);
    assert_eq!(library.pad_properties.len(), 33);
    let heatsink = library
        .pads
        .iter()
        .zip(&library.pad_properties)
        .filter(|(_, property)| **property == PadFabricationProperty::Heatsink)
        .map(|(pad, _)| (pad.number.as_str(), pad.pad_type.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(heatsink, vec![("15", "thru_hole"); 8]);
    assert!(library.points.is_empty());
    assert_eq!(
        library.needs_kicad_10_0_7(),
        Some("pad fabrication properties".to_string())
    );
}

#[test]
fn a_library_reference_point_is_read() {
    let library = parse_library_footprint(ISSUE_283_DIP8_ID, ISSUE_283_DIP8).unwrap();
    assert_eq!(
        library.points,
        vec![LibraryPoint {
            x: 3.81,
            y: 3.81,
            size: 1.27,
            layer: "F.Fab".to_string(),
        }]
    );
    assert!(
        library
            .pad_properties
            .iter()
            .all(|property| *property == PadFabricationProperty::None)
    );
    assert_eq!(
        library.needs_kicad_10_0_7().as_deref(),
        Some("a reference point")
    );
}

#[test]
fn a_point_clause_kicad_does_not_read_is_refused() {
    let source = ISSUE_283_DIP8.replace(
        "\t\t(layer \"F.Fab\")\n\t)\n\t(embedded_fonts",
        "\t\t(layer \"F.Fab\")\n\t\t(future_clause yes)\n\t)\n\t(embedded_fonts",
    );
    assert_ne!(source, ISSUE_283_DIP8, "the edit must land");
    let error = parse_library_footprint(ISSUE_283_DIP8_ID, &source).unwrap_err();
    assert_eq!(
        format!("{error:#}"),
        "footprint point clause 'future_clause' is not supported by typed library refresh"
    );
}

fn names_10_0_7(plan: &UpdatePlan) -> Option<&str> {
    plan.skipped_footprints
        .iter()
        .find(|diagnostic| diagnostic.message.contains("10.0.7"))
        .map(|diagnostic| diagnostic.message.as_str())
}

#[test]
fn kicad_before_10_0_7_keeps_refusing_both_clauses() {
    for (library_id, source, what) in [
        (
            ISSUE_283_DFN14_ID,
            ISSUE_283_DFN14,
            "pad fabrication properties",
        ),
        (ISSUE_283_DIP8_ID, ISSUE_283_DIP8, "a reference point"),
    ] {
        let plan = plan_on(&kicad(10, 0, 6), library_id, source);
        assert_eq!(plan.status, PlanStatus::Noop, "{library_id}");
        assert!(plan.prepared_items.is_empty());
        assert_eq!(
            plan.skipped_footprints.len(),
            1,
            "{:?}",
            plan.skipped_footprints
        );
        let diagnostic = &plan.skipped_footprints[0];
        assert_eq!(diagnostic.code, "unsupported_library_footprint");
        assert_eq!(diagnostic.reference.as_deref(), Some("U1"));
        assert_eq!(
            diagnostic.message,
            format!(
                "footprint '{library_id}' has {what}, which KiCad's API carries only from \
                     KiCad 10.0.7; this KiCad is 10.0.6"
            )
        );
        // From 10.0.7 the gate lets the footprint through.
        for version in [kicad(10, 0, 7), kicad(10, 0, 8), kicad(10, 99, 0)] {
            let plan = plan_on(&version, library_id, source);
            assert_eq!(
                names_10_0_7(&plan),
                None,
                "{library_id} on {}",
                version.full_version
            );
        }
    }
}

#[test]
fn kicad_before_10_0_7_still_refreshes_a_footprint_without_either() {
    // `(property none)` is KiCad's own "no property": nothing to carry.
    let none = ISSUE_283_DFN14.replace("(property pad_prop_heatsink)", "(property none)");
    let plan = plan_on(&kicad(10, 0, 6), ISSUE_283_DFN14_ID, &none);
    assert_eq!(names_10_0_7(&plan), None, "{:?}", plan.diagnostics);
    let plan = plan_on(&kicad(10, 0, 0), "Test:Socket", KICAD_LIBRARY_FOOTPRINT);
    assert_eq!(names_10_0_7(&plan), None, "{:?}", plan.diagnostics);
}
