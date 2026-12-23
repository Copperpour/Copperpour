//! `create_footprint` writes the KiCad 10 format KiCad itself writes, and its
//! courtyard and silk go around the body (#711).

use super::footprint_ops::FootprintLayers;
use super::*;
use crate::tools::footprint_kicad10::{Graphic, Shape};
use crate::tools::library_footprint::validate_supported_children;

use copperpour_tool_api::test_support::test_ctx as ctx;

/// `text` with its UUIDs and generator masked: KiCad gives new UUIDs on each
/// save and writes `pcbnew` as the generator.
fn masked(text: &str) -> String {
    solder_margins::without_uuids(text)
        .replace("(generator \"copperpour\")", "(generator \"pcbnew\")")
}

async fn created(arguments: serde_json::Value) -> String {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("F.kicad_mod");
    let mut arguments = arguments;
    arguments["output"] = json!(path);
    let result = handle_create_footprint(&arguments, &ctx()).await.unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    std::fs::read_to_string(path).unwrap()
}

/// KiCad 10.0.8's `kicad-cli fp upgrade --force` of what `create_footprint`
/// wrote for these arguments gives the same file, UUIDs and generator aside.
/// Provenance in tests/fixtures/create_footprint_kicad10.README.md.
#[tokio::test]
async fn create_footprint_writes_what_kicad_writes() {
    let cases = [
        (
            "smd_body",
            json!({"name": "SMD2", "description": "two pads \"quoted\"", "body_width": 4, "body_height": 2,
                "pads": [{"number": "2", "type": "smd", "shape": "roundrect", "x": 1.5, "y": 0, "width": 0.8, "height": 1.2, "roundrect_rratio": 0.25},
                         {"number": "1", "type": "smd", "shape": "rect", "x": -1.5, "y": 0, "width": 0.8, "height": 1.2}],
                "model": {"path": "${KICAD10_3DMODEL_DIR}/x.step", "rotate": {"z": 90}, "offset": {"x": 0.1, "y": -0.2}}}),
            include_str!(
                "../../../copperpour-core/tests/fixtures/create_footprint_smd_body_kicad10.kicad_mod"
            ),
        ),
        (
            "tht",
            json!({"name": "THT3",
                "pads": [{"number": "10", "type": "thru_hole", "shape": "rect", "x": 0, "y": 0, "width": 1.7, "height": 1.7, "drill": 1.0, "fabrication_property": "castellated"},
                         {"number": "2", "type": "thru_hole", "shape": "oval", "x": 2.54, "y": 0, "width": 1.7, "height": 2.2, "drill": {"shape": "oval", "width": 0.8, "height": 1.2}, "rotation": 90},
                         {"number": "", "type": "np_thru_hole", "shape": "circle", "x": 5, "y": 0, "width": 2, "height": 2, "drill": 2},
                         {"number": "3", "type": "thru_hole", "shape": "circle", "x": 2.54, "y": 2.54, "width": 1.7, "height": 1.7, "drill": 1.0, "rotation": -90}]}),
            include_str!(
                "../../../copperpour-core/tests/fixtures/create_footprint_tht_kicad10.kicad_mod"
            ),
        ),
        (
            "large_body",
            json!({"name": "BOURNS", "body_width": 12.62, "body_height": 8.48,
                "pads": [{"number": "1", "type": "smd", "shape": "rect", "x": -5.715, "y": 0, "width": 2.5, "height": 3},
                         {"number": "2", "type": "smd", "shape": "rect", "x": 5.715, "y": 0, "width": 2.5, "height": 3},
                         {"number": "3", "type": "smd", "shape": "custom", "x": 0, "y": 3, "width": 0.5, "height": 0.5,
                          "custom_shape": {"anchor": "circle", "primitives": [{"type": "poly", "points": [{"x": -1, "y": -0.5}, {"x": 1, "y": -0.5}, {"x": 1, "y": 0.5}, {"x": -1, "y": 0.5}], "stroke_width_mm": 0.0, "fill": "solid"}]}}]}),
            include_str!(
                "../../../copperpour-core/tests/fixtures/create_footprint_large_body_kicad10.kicad_mod"
            ),
        ),
        (
            "back_without_silk",
            json!({"name": "Back", "silkscreen": "none",
                "pads": [{"number": "1", "type": "smd", "shape": "rect", "x": -2, "y": 0, "width": 1, "height": 1, "layers": ["B.Cu", "B.Mask"]},
                         {"number": "2", "type": "smd", "shape": "rect", "x": 2, "y": 0, "width": 1, "height": 1, "layers": ["B.Cu", "B.Mask"]}]}),
            include_str!(
                "../../../copperpour-core/tests/fixtures/create_footprint_back_kicad10.kicad_mod"
            ),
        ),
        (
            "no_pin1",
            json!({"name": "C_0805", "pin1_mark": false, "body_width": 2, "body_height": 1.25,
                "pads": [{"number": "1", "type": "smd", "shape": "roundrect", "x": -0.95, "y": 0, "width": 1, "height": 1.45, "roundrect_rratio": 0.25},
                         {"number": "2", "type": "smd", "shape": "roundrect", "x": 0.95, "y": 0, "width": 1, "height": 1.45, "roundrect_rratio": 0.25}]}),
            include_str!(
                "../../../copperpour-core/tests/fixtures/create_footprint_no_pin1_kicad10.kicad_mod"
            ),
        ),
    ];
    for (case, mut arguments, kicad) in cases {
        arguments["fab_reference"] = json!(false);
        let written = created(arguments).await;
        assert_eq!(masked(&written), masked(kicad), "{case}");
        assert!(written.contains("(generator \"copperpour\")"), "{case}");
        assert_eq!(
            written.matches("(uuid \"").count(),
            kicad.matches("(uuid \"").count(),
            "{case}: every item has its own UUID"
        );
    }
}

/// Back-only pad coordinates are already defined on the back. The default
/// silk outline and pin-1 dot, fab outline, and visible fields follow them.
#[tokio::test]
async fn create_footprint_back_silkscreen_matches_kicad() {
    for (name, body, kicad) in [
        (
            "BackOutline",
            None,
            include_str!(
                "../../../copperpour-core/tests/fixtures/create_footprint_back_outline_kicad10.kicad_mod"
            ),
        ),
        (
            "BackBody",
            Some((6, 3)),
            include_str!(
                "../../../copperpour-core/tests/fixtures/create_footprint_back_body_kicad10.kicad_mod"
            ),
        ),
    ] {
        let mut arguments = json!({
            "name": name, "fab_reference": false,
            "pads": [
                {"number": "1", "type": "smd", "shape": "rect",
                 "x": -2, "y": 0, "width": 1, "height": 1, "layers": ["B.Cu", "B.Mask"]},
                {"number": "2", "type": "smd", "shape": "rect",
                 "x": 2, "y": 0, "width": 1, "height": 1, "layers": ["B.Cu", "B.Mask"]}
            ]
        });
        if let Some((width, height)) = body {
            arguments["body_width"] = json!(width);
            arguments["body_height"] = json!(height);
        }
        let written = created(arguments).await;
        assert_eq!(masked(&written), masked(kicad), "{name}");
    }
}

#[tokio::test]
async fn default_fab_reference_matches_kicads_back_side_resave() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("BackFab.kicad_mod");
    let (error, result, _) = crate::test_support::served_tool(
        "create_footprint",
        json!({
            "output": path, "name": "BackFab", "silkscreen": "none", "pin1_mark": false,
            "pads": [{"number":"1", "type":"smd", "shape":"rect", "x":3, "y":-2,
                      "width":2, "height":1, "layers":["B.Cu", "B.Mask"]}]
        }),
    )
    .await;
    assert!(!error, "{result}");
    let written = std::fs::read_to_string(path).unwrap();
    let kicad = include_str!(
        "../../../copperpour-core/tests/fixtures/create_footprint_fab_reference_kicad10.kicad_mod"
    );
    assert_eq!(masked(&written), masked(kicad));
    validate_supported_children(&parse_sexp(&written).unwrap()).unwrap();
}

#[tokio::test]
async fn fab_reference_is_centred_on_the_body_and_editable_by_id() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Mixed.kicad_mod");
    let (error, result, _) = crate::test_support::served_tool(
        "create_footprint",
        json!({
            "name": "Mixed", "output": path, "fab_reference": true,
            "body_width": 8, "body_height": 5,
            "pads": [
                {"number":"1", "type":"smd", "shape":"rect", "x":1, "y":1, "width":2, "height":2},
                {"number":"2", "type":"smd", "shape":"rect", "x":5, "y":3, "width":1, "height":2, "layers":["B.Cu"]}
            ]
        }),
    )
    .await;
    assert!(!error, "{result}");
    let written = std::fs::read_to_string(&path).unwrap();
    let root = parse_sexp(&written).unwrap();
    let texts = root.find_all("fp_text");
    assert_eq!(texts.len(), 1);
    let text = texts[0];
    assert_eq!(text.get(2).unwrap().as_str(), Some("${REFERENCE}"));
    assert_eq!(text.find_str("layer"), Some("F.Fab"));
    assert!(text.find("effects").unwrap().find("justify").is_none());
    // Pad extents run from (0, 0) to (5.5, 4), not centred on the origin.
    let at = text.find("at").unwrap();
    assert_eq!((at.get_f64(1), at.get_f64(2)), (Some(2.75), Some(2.0)));
    let id = text.find_str("uuid").unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(written.matches(id).count(), 1);
    let (error, result, _) = crate::test_support::served_tool(
        "set_footprint_graphics",
        json!({"footprint_path": path, "mode":"delete", "selector":{"item_id":id}}),
    )
    .await;
    assert!(!error, "{result}");
    let saved = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(saved.find("fp_text").is_none());
    assert_eq!(saved.find_all("property").len(), 4);
}

/// Two writes of the same footprint differ in their UUIDs only.
#[tokio::test]
async fn each_write_gives_new_uuids() {
    let arguments = json!({"name": "R", "pads": [
        {"number": "1", "type": "smd", "shape": "rect", "x": -1, "y": 0, "width": 1, "height": 1},
        {"number": "2", "type": "smd", "shape": "rect", "x": 1, "y": 0, "width": 1, "height": 1}]});
    let (first, second) = (created(arguments.clone()).await, created(arguments).await);
    assert_ne!(first, second);
    assert_eq!(masked(&first), masked(&second));
}

fn pad(number: &str, x: f64, y: f64, w: f64, h: f64) -> PadGeom {
    PadGeom {
        number: number.into(),
        pad_type: "smd".into(),
        x,
        y,
        w,
        h,
        rotation: 0.0,
        custom_bounds: None,
    }
}

fn on(outlines: &FootprintOutlines, layer: &str) -> Vec<Shape> {
    outlines
        .graphics
        .iter()
        .filter(|graphic: &&Graphic| graphic.layer == layer)
        .map(|graphic| graphic.shape.clone())
        .collect()
}

fn rounded(shapes: Vec<Shape>) -> Vec<Shape> {
    let r = |(x, y): (f64, f64)| (round6(x), round6(y));
    shapes
        .into_iter()
        .map(|shape| match shape {
            Shape::Line { start, end } => Shape::Line {
                start: r(start),
                end: r(end),
            },
            Shape::Rect { start, end } => Shape::Rect {
                start: r(start),
                end: r(end),
            },
            other => other,
        })
        .collect()
}

/// #704's example: a Bourns 70AAJ-5-M0, body 12.62 x 8.48 mm, pads spanning
/// x ±5.715. Before, the courtyard was x ±5.965 and the silk x ±5.865, inside
/// the body.
#[test]
fn the_courtyard_and_silk_go_around_the_body() {
    let pads = [
        pad("1", -4.465, 0.0, 2.5, 3.0),
        pad("2", 4.465, 0.0, 2.5, 3.0),
    ];
    let outlines = build_footprint_graphics(
        &json!({ "body_width": 12.62, "body_height": 8.48 }),
        &pads,
        &FootprintLayers::FRONT,
        Silkscreen::Outline,
    );
    assert_eq!(
        rounded(on(&outlines, "F.CrtYd")),
        [Shape::Rect {
            start: (-6.56, -4.49),
            end: (6.56, 4.49)
        }],
        "body plus the 0.25 mm SMD clearance"
    );
    let line = |start, end| Shape::Line { start, end };
    let mut silk = rounded(on(&outlines, "F.SilkS"));
    silk.retain(|shape| matches!(shape, Shape::Line { .. }));
    assert_eq!(
        silk,
        [
            line((-6.42, -4.35), (6.42, -4.35)),
            line((-6.42, 4.35), (6.42, 4.35)),
            line((-6.42, -4.35), (-6.42, 4.35)),
            line((6.42, -4.35), (6.42, 4.35)),
        ],
        "0.11 mm outside the body, unbroken: no pad comes within 0.2 mm"
    );
    assert_eq!(outlines.reference_at.1, -4.49 - 1.0);
}

/// Where the silk outline crosses or nears a pad, it is broken so that its
/// edge keeps 0.2 mm from the copper; pieces shorter than the line are dropped.
#[test]
fn the_silk_is_broken_near_pads() {
    // A 3 x 3 mm body whose side pads reach past it.
    let pads = [
        pad("1", -1.45, -0.5, 0.8, 0.3),
        pad("2", -1.45, 0.5, 0.8, 0.3),
        pad("3", 1.45, 0.5, 0.8, 0.3),
        pad("4", 1.45, -0.5, 0.8, 0.3),
    ];
    let outlines = build_footprint_graphics(
        &json!({ "body_width": 3.0, "body_height": 3.0 }),
        &pads,
        &FootprintLayers::FRONT,
        Silkscreen::Outline,
    );
    let keep_out = SILK_PAD_CLEARANCE + SILK_WIDTH / 2.0;
    let mut pieces = 0;
    for shape in on(&outlines, "F.SilkS") {
        let Shape::Line { start, end } = shape else {
            continue;
        };
        pieces += 1;
        assert!(
            ((end.0 - start.0).abs() + (end.1 - start.1).abs()) >= SILK_WIDTH,
            "{start:?} {end:?}"
        );
        for pad in &pads {
            let (x0, y0, x1, y1) = pad.extent();
            let apart = start.0.max(end.0) <= x0 - keep_out + 1e-9
                || start.0.min(end.0) >= x1 + keep_out - 1e-9
                || start.1.max(end.1) <= y0 - keep_out + 1e-9
                || start.1.min(end.1) >= y1 + keep_out - 1e-9;
            assert!(apart, "silk {start:?}-{end:?} too near pad {}", pad.number);
        }
    }
    // Top and bottom whole; each side broken around its two pads into three.
    assert_eq!(pieces, 2 + 3 + 3, "{:?}", on(&outlines, "F.SilkS"));
}

/// Without a body, the courtyard and silk follow the pad envelope as before.
#[test]
fn without_a_body_the_outlines_follow_the_pads() {
    let pads = [pad("1", -1.0, 0.0, 0.6, 0.8), pad("2", 1.0, 0.0, 0.6, 0.8)];
    let outlines = build_footprint_graphics(
        &json!({}),
        &pads,
        &FootprintLayers::FRONT,
        Silkscreen::Outline,
    );
    assert_eq!(
        rounded(on(&outlines, "F.CrtYd")),
        [Shape::Rect {
            start: (-1.55, -0.65),
            end: (1.55, 0.65)
        }]
    );
    let silk = rounded(on(&outlines, "F.SilkS"));
    assert!(silk.contains(&Shape::Rect {
        start: (-1.45, -0.55),
        end: (1.45, 0.55)
    }));
}

#[test]
fn pin1_dot_is_omitted_when_no_interior_position_fits() {
    for pads in [
        [pad("1", -0.5, 0.0, 0.8, 0.8), pad("2", 0.5, 0.0, 0.8, 0.8)],
        [pad("1", -1.0, 0.0, 0.2, 0.2), pad("2", 1.0, 0.0, 0.2, 0.2)],
        [pad("1", 0.0, -1.0, 0.2, 0.2), pad("2", 0.0, 1.0, 0.2, 0.2)],
        [pad("1", 0.0, -0.5, 0.8, 0.8), pad("2", 0.0, 0.5, 0.8, 0.8)],
    ] {
        let outlines = build_footprint_graphics(
            &json!({}),
            &pads,
            &FootprintLayers::FRONT,
            Silkscreen::Pin1Only,
        );
        assert!(on(&outlines, "F.SilkS").is_empty(), "{pads:?}");
        assert!(matches!(
            on(&outlines, "F.Fab").as_slice(),
            [Shape::Poly { .. }]
        ));
    }
}

#[tokio::test]
async fn create_footprint_dot_clears_custom_copper() {
    let written = created(json!({
        "name": "Custom", "silkscreen": "pin1_only",
        "pads": [
            {"number": "1", "type": "smd", "shape": "custom",
             "x": -2, "y": 0, "width": 1, "height": 1,
             "custom_shape": {"anchor": "rect", "primitives": [
                 {"type": "rect", "start": {"x": 0, "y": -0.5},
                  "end": {"x": 1.2, "y": 0.5}, "stroke_width_mm": 0.0, "fill": "solid"}
             ]}},
            {"number": "2", "type": "smd", "shape": "rect",
             "x": 2, "y": 0, "width": 1, "height": 1}
        ]
    }))
    .await;
    let footprint = parse_sexp(&written).unwrap();
    let dot = footprint.find("fp_circle").unwrap();
    // The custom copper reaches x=-0.8. A 0.2 mm outer radius and 0.2 mm
    // clearance place the circle centre at x=-0.4.
    assert_eq!(dot.find("center").unwrap().get_f64(1), Some(-0.4));
}

#[test]
fn pin1_dot_tries_both_directions_on_a_centered_axis() {
    for (horizontal, blocked) in [(true, 1.0), (true, -1.0), (false, 1.0), (false, -1.0)] {
        let position = |along| {
            if horizontal {
                (along, 0.0)
            } else {
                (0.0, along)
            }
        };
        let make_pad = |number, along, size| {
            let (x, y) = position(along);
            pad(number, x, y, size, size)
        };
        let pads = [
            make_pad("1", 0.0, 1.0),
            make_pad("2", -2.0, 1.0),
            make_pad("3", 2.0, 1.0),
            make_pad("4", blocked, 0.5),
        ];
        let outlines = build_footprint_graphics(
            &json!({}),
            &pads,
            &FootprintLayers::FRONT,
            Silkscreen::Pin1Only,
        );
        let silk = on(&outlines, "F.SilkS");
        let [Shape::Circle { center, .. }] = silk.as_slice() else {
            panic!(
                "expected one pin-1 dot on horizontal={horizontal}, blocker={blocked}: {silk:?}"
            );
        };
        assert_eq!(*center, position(-blocked * 0.9));
    }
}

/// With a body, the pin-1 dot must stay outside the body box (so the assembled
/// package does not hide it) and clear of all pads; without a body, it stays
/// inside the pad envelope (#966).
#[test]
fn pin1_dot_stays_outside_body_and_inside_when_body_is_omitted() {
    let dot_center = |outlines: &FootprintOutlines| -> Option<(f64, f64)> {
        on(outlines, "F.SilkS").into_iter().find_map(|shape| {
            if let Shape::Circle { center, .. } = shape {
                Some((round6(center.0), round6(center.1)))
            } else {
                None
            }
        })
    };
    let outer_radius = 0.2;
    let gap = outer_radius + SILK_PAD_CLEARANCE;
    let outside_box = |(x, y): (f64, f64), (x0, y0, x1, y1): (f64, f64, f64, f64)| {
        x <= x0 - outer_radius + 1e-9
            || x >= x1 + outer_radius - 1e-9
            || y <= y0 - outer_radius + 1e-9
            || y >= y1 + outer_radius - 1e-9
    };
    let clears_pads = |(x, y): (f64, f64), pads: &[PadGeom]| {
        pads.iter().all(|pad| {
            let (x0, y0, x1, y1) = pad.extent();
            x <= x0 - gap + 1e-9
                || x >= x1 + gap - 1e-9
                || y <= y0 - gap + 1e-9
                || y >= y1 + gap - 1e-9
        })
    };

    // SOIC-8 from #966: 3.9 x 4.9 mm body, pads on left and right.
    let soic8_pads = [
        pad("1", -2.55, -1.905, 1.2, 0.6),
        pad("2", -2.55, -0.635, 1.2, 0.6),
        pad("3", -2.55, 0.635, 1.2, 0.6),
        pad("4", -2.55, 1.905, 1.2, 0.6),
        pad("5", 2.55, 1.905, 1.2, 0.6),
        pad("6", 2.55, 0.635, 1.2, 0.6),
        pad("7", 2.55, -0.635, 1.2, 0.6),
        pad("8", 2.55, -1.905, 1.2, 0.6),
    ];
    for mode in [Silkscreen::Outline, Silkscreen::Pin1Only] {
        let outlines = build_footprint_graphics(
            &json!({ "body_width": 3.9, "body_height": 4.9 }),
            &soic8_pads,
            &FootprintLayers::FRONT,
            mode,
        );
        let center = dot_center(&outlines).expect("SOIC-8 with body should have a pin-1 dot");
        assert!(
            outside_box(center, (-1.95, -2.45, 1.95, 2.45)),
            "dot {center:?} fell inside the SOIC-8 body"
        );
        assert!(
            clears_pads(center, &soic8_pads),
            "dot {center:?} violates pad clearance on SOIC-8"
        );
        assert_eq!(center, (-3.55, -1.905));
    }

    // Without a body, the same SOIC-8 keeps the interior dot position.
    let no_body = build_footprint_graphics(
        &json!({}),
        &soic8_pads,
        &FootprintLayers::FRONT,
        Silkscreen::Outline,
    );
    let interior = dot_center(&no_body).expect("SOIC-8 without body should have an interior dot");
    assert_eq!(interior, (-1.55, -1.905));

    // Pads inside a wider body: dot clears the body and its silk outline.
    let inside_pads = [pad("1", -1.5, 0.0, 0.8, 1.2), pad("2", 1.5, 0.0, 0.8, 1.2)];
    let inside_outlines = build_footprint_graphics(
        &json!({ "body_width": 4.0, "body_height": 2.0 }),
        &inside_pads,
        &FootprintLayers::FRONT,
        Silkscreen::Outline,
    );
    let inside_dot = dot_center(&inside_outlines).expect("dot outside body");
    assert_eq!(inside_dot, (-2.51, 0.0));
    assert!(outside_box(inside_dot, (-2.0, -1.0, 2.0, 1.0)));
    assert!(clears_pads(inside_dot, &inside_pads));

    // Pin 1 on the top edge (|dy| > |dx|): dot goes outside the top body edge.
    let top_pads = [pad("1", 0.0, -1.5, 1.0, 0.8), pad("2", 0.0, 1.5, 1.0, 0.8)];
    let top_outlines = build_footprint_graphics(
        &json!({ "body_width": 2.0, "body_height": 4.0 }),
        &top_pads,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    let top_dot = dot_center(&top_outlines).expect("dot outside top edge");
    assert_eq!(top_dot, (0.0, -2.51));
    assert!(outside_box(top_dot, (-1.0, -2.0, 1.0, 2.0)));
    assert!(clears_pads(top_dot, &top_pads));

    // Pin 1 on the right and bottom edges: dot goes outside the right/bottom body edge.
    let right_pads = [pad("1", 1.5, 0.0, 0.8, 1.2), pad("2", -1.5, 0.0, 0.8, 1.2)];
    let right_outlines = build_footprint_graphics(
        &json!({ "body_width": 4.0, "body_height": 2.0 }),
        &right_pads,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    assert_eq!(dot_center(&right_outlines), Some((2.51, 0.0)));

    let bottom_pads = [pad("1", 0.0, 1.5, 1.0, 0.8), pad("2", 0.0, -1.5, 1.0, 0.8)];
    let bottom_outlines = build_footprint_graphics(
        &json!({ "body_width": 2.0, "body_height": 4.0 }),
        &bottom_pads,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    assert_eq!(dot_center(&bottom_outlines), Some((0.0, 2.51)));

    // Pin 1 protruding past the right, top, and bottom body edges: dot clears
    // the pad extent rather than landing on the pad at body_edge ± body_gap.
    let right_protruding = [pad("1", 2.5, 0.0, 1.2, 0.6), pad("2", -2.5, 0.0, 1.2, 0.6)];
    let right_protruding_outlines = build_footprint_graphics(
        &json!({ "body_width": 4.0, "body_height": 2.0 }),
        &right_protruding,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    assert_eq!(dot_center(&right_protruding_outlines), Some((3.5, 0.0)));

    let top_protruding = [pad("1", 0.0, -2.5, 0.6, 1.2), pad("2", 0.0, 2.5, 0.6, 1.2)];
    let top_protruding_outlines = build_footprint_graphics(
        &json!({ "body_width": 2.0, "body_height": 4.0 }),
        &top_protruding,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    assert_eq!(dot_center(&top_protruding_outlines), Some((0.0, -3.5)));

    let bottom_protruding = [pad("1", 0.0, 2.5, 0.6, 1.2), pad("2", 0.0, -2.5, 0.6, 1.2)];
    let bottom_protruding_outlines = build_footprint_graphics(
        &json!({ "body_width": 2.0, "body_height": 4.0 }),
        &bottom_protruding,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    assert_eq!(dot_center(&bottom_protruding_outlines), Some((0.0, 3.5)));

    // Primary outward side blocked by another pad: falls back to the secondary outward axis.
    let blocked_left_pads = [
        pad("1", -1.0, 0.0, 0.8, 0.8),
        pad("2", 1.0, 0.0, 0.8, 0.8),
        pad("3", -2.51, 0.0, 0.6, 0.6),
        pad("4", 2.51, 0.0, 0.6, 0.6),
    ];
    let fallback_outlines = build_footprint_graphics(
        &json!({ "body_width": 4.0, "body_height": 2.0 }),
        &blocked_left_pads,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    let fallback_dot = dot_center(&fallback_outlines).expect("fallback dot outside body");
    assert!(outside_box(fallback_dot, (-2.0, -1.0, 2.0, 1.0)));
    assert!(clears_pads(fallback_dot, &blocked_left_pads));
    assert_eq!(fallback_dot, (-1.0, -1.51));

    // All outward candidates blocked: omit the dot rather than overlapping copper.
    let all_blocked_pads = [
        pad("1", -1.0, -1.0, 0.8, 0.8),
        pad("2", 1.0, 1.0, 0.8, 0.8),
        pad("3", -2.51, -1.0, 0.6, 0.6),
        pad("4", 2.51, 1.0, 0.6, 0.6),
        pad("5", -1.0, -2.51, 0.6, 0.6),
        pad("6", 1.0, 2.51, 0.6, 0.6),
    ];
    let omitted = build_footprint_graphics(
        &json!({ "body_width": 4.0, "body_height": 4.0 }),
        &all_blocked_pads,
        &FootprintLayers::FRONT,
        Silkscreen::Pin1Only,
    );
    assert_eq!(dot_center(&omitted), None);
}

#[test]
fn a_rotated_pad_counts_with_its_rotated_extent() {
    let mut rotated = pad("1", 0.0, 0.0, 0.8, 1.2);
    rotated.rotation = 90.0;
    let (x0, y0, x1, y1) = rotated.extent();
    assert_eq!(
        (round6(x0), round6(y0), round6(x1), round6(y1)),
        (-0.6, -0.4, 0.6, 0.4)
    );
}

#[test]
fn body_height_is_described_as_the_bodys_y_size() {
    let tool = footprint_tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|tool| tool.name == "create_footprint")
        .unwrap();
    let description = tool.input_schema["properties"]["body_height"]["description"]
        .as_str()
        .unwrap();
    assert!(description.contains("size along Y"), "{description}");
    assert!(description.contains("not the 3D height"), "{description}");
}

/// A piece of silk shorter than a line's width is dropped, not drawn as a dot.
#[test]
fn silk_slivers_are_dropped() {
    // The pad's keep-out spans x ±0.96 (0.7 + 0.2 + half the 0.12 line).
    let pads = [pad("1", 0.0, 0.0, 1.4, 0.2)];
    assert_eq!(
        silk_pieces(&pads, true, 0.0, -1.0, 1.0),
        Vec::<(f64, f64)>::new()
    );
    let kept = silk_pieces(&pads, true, 0.0, -1.2, 1.2);
    assert_eq!(kept.len(), 2, "{kept:?}");
    for (start, end) in kept {
        assert!((end - start - 0.24).abs() < 1e-9, "{start} {end}");
    }
}

/// Each graphic the footprint draws, as its kind and layer.
fn drawn(footprint: &SexpNode) -> Vec<(String, String)> {
    footprint
        .children()
        .unwrap()
        .iter()
        .filter_map(|node| {
            let kind = node.head().filter(|head| head.starts_with("fp_"))?;
            Some((kind.to_string(), node.find_str("layer")?.to_string()))
        })
        .collect()
}

/// `pin1_mark: false` draws neither the silk dot nor the fab outline's cut
/// corner, like KiCad's stock C_0805_2012Metric (#1189). `true` writes what
/// omitting it writes.
#[tokio::test]
async fn pin1_mark_false_draws_no_dot_and_a_plain_fab_rect() {
    let tmp = tempfile::tempdir().unwrap();
    let c0805 = json!([
        {"number": "1", "type": "smd", "shape": "roundrect", "x": -0.95, "y": 0, "width": 1, "height": 1.45},
        {"number": "2", "type": "smd", "shape": "roundrect", "x": 0.95, "y": 0, "width": 1, "height": 1.45}
    ]);
    let back = json!([
        {"number": "1", "type": "smd", "shape": "rect", "x": -2, "y": 0, "width": 1, "height": 1, "layers": ["B.Cu", "B.Mask"]},
        {"number": "2", "type": "smd", "shape": "rect", "x": 2, "y": 0, "width": 1, "height": 1, "layers": ["B.Cu", "B.Mask"]}
    ]);
    for (case, pads, silkscreen, body, silk, fab) in [
        ("outline", &c0805, "outline", true, "F.SilkS", "F.Fab"),
        ("none", &c0805, "none", false, "F.SilkS", "F.Fab"),
        ("back", &back, "outline", false, "B.SilkS", "B.Fab"),
    ] {
        let mut written = Vec::new();
        for pin1_mark in [None, Some(true), Some(false)] {
            let path = tmp.path().join(format!("{case}_{pin1_mark:?}.kicad_mod"));
            let mut arguments = json!({
                "output": path, "name": "C", "silkscreen": silkscreen, "pads": pads
            });
            if body {
                arguments["body_width"] = json!(2);
                arguments["body_height"] = json!(1.25);
            }
            if let Some(mark) = pin1_mark {
                arguments["pin1_mark"] = json!(mark);
            }
            let (is_error, result, captured) =
                crate::test_support::served_tool("create_footprint", arguments).await;
            assert!(!is_error, "{case} {pin1_mark:?}: {result}");
            assert_eq!(captured, 0, "{result}");
            let text = std::fs::read_to_string(&path).unwrap();
            let footprint = parse_sexp(&text).unwrap();
            let drawn = drawn(&footprint);
            let has = |kind: &str, layer: &str| drawn.iter().any(|d| d.0 == kind && d.1 == layer);
            let marked = pin1_mark != Some(false);
            let dot = marked && silkscreen == "outline";
            let label = format!("{case} {pin1_mark:?}: {drawn:?}");
            assert_eq!(result["pin1_marked"], dot, "{label}");
            assert_eq!(has("fp_circle", silk), dot, "{label}");
            assert_eq!(has("fp_poly", fab), marked, "{label}");
            assert_eq!(has("fp_rect", fab), !marked, "{label}");
            let silk_outline = drawn
                .iter()
                .any(|(kind, layer)| layer == silk && kind != "fp_circle");
            assert_eq!(silk_outline, silkscreen == "outline", "{label}");
            validate_supported_children(&footprint).unwrap();
            written.push(text);
        }
        assert_eq!(masked(&written[0]), masked(&written[1]), "{case}");
    }
}

/// `silkscreen: pin1_only` draws only the dot `pin1_mark: false` leaves out,
/// so that pair is refused before anything is written (#1189).
#[tokio::test]
async fn pin1_only_without_a_pin1_mark_is_refused_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("R.kicad_mod");
    let (is_error, result, captured) = crate::test_support::served_tool(
        "create_footprint",
        json!({
            "output": path, "name": "R", "silkscreen": "pin1_only", "pin1_mark": false,
            "pads": [
                {"number": "1", "type": "smd", "shape": "rect", "x": -1, "y": 0, "width": 1, "height": 1},
                {"number": "2", "type": "smd", "shape": "rect", "x": 1, "y": 0, "width": 1, "height": 1}
            ]
        }),
    )
    .await;
    assert!(is_error, "{result}");
    assert_eq!(result["error"]["kind"], "invalid_argument", "{result}");
    assert_eq!(result["error"]["field"], "pin1_mark", "{result}");
    assert_eq!(
        result["error"]["reason"],
        "cannot be false with silkscreen pin1_only, which draws only the pin-1 dot"
    );
    assert_eq!(captured, 0, "{result}");
    assert!(!path.exists(), "nothing is written");
}

/// Direct calls must reject non-booleans, including explicit null.
#[tokio::test]
async fn non_boolean_pin1_mark_or_fab_reference_is_refused_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("R.kicad_mod");
    for (key, value) in [
        ("pin1_mark", json!("false")),
        ("pin1_mark", json!(null)),
        ("fab_reference", json!("false")),
        ("fab_reference", json!(null)),
    ] {
        let arguments = json!({
            "output": path, "name": "R", (key): value,
            "pads": [{"number": "1", "type": "smd", "shape": "rect", "x": 0, "y": 0, "width": 1, "height": 1}]
        });
        let result = handle_create_footprint(&arguments, &ctx()).await.unwrap();
        assert!(result.is_error, "{key}: {:?}", result.content);
        let refusal = copperpour_tool_api::test_support::result_json(&result);
        assert_eq!(refusal["error"]["kind"], "invalid_argument", "{refusal}");
        assert_eq!(refusal["error"]["field"], key, "{refusal}");
        assert_eq!(refusal["error"]["reason"], "must be a boolean", "{refusal}");
        assert!(!path.exists(), "{key}: nothing is written");
        let (error, body, captured) =
            crate::test_support::served_tool("create_footprint", arguments).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], key);
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("boolean")
        );
        assert_eq!(captured, 0);
        assert!(!path.exists());
    }
}
