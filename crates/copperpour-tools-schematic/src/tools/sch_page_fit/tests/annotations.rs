//! Images, directive labels and rule areas. Every number is ink measured in KiCad
//! 10.0.9's own plot, recorded in schematic_page_fit_kicad10.README.md.
use super::*;

const ANNOTATIONS: &str = "schematic_page_fit_annotations_kicad10.kicad_sch";
const PLAIN_IMAGE: &str = "0926b915-5daa-5826-8498-dcab0599b662";
const SCALED_IMAGE: &str = "0d06741b-e5e6-5dfd-aec6-82fe95b1c650";
const LOW_RES_IMAGE: &str = "b726823f-8b2a-5445-8a87-3ee3c41f7b6e";
const UNITLESS_IMAGE: &str = "c9376f1f-804c-5358-8703-c2a858508301";
const DASHED_AREA: &str = "237e7543-4dc4-516e-8c50-071315954178";
const SOLID_AREA: &str = "64be808b-5782-576b-9bf4-c2402b08192a";
const THICK_AREA: &str = "86e68eee-86e9-53d1-8c33-7ddbd22ac05d";
const FILLED_AREA: &str = "98938cfa-4e92-59cf-8b0c-f0e58ce1e640";
const ROUND_FLAG: &str = "a92be05a-6a78-5c50-9235-cfaaff5307ad";
const DOT_LEFT: &str = "98f2a573-1219-5277-932f-05d069a0c892";
const DIAMOND_UP: &str = "e7252632-f59f-5988-8ba3-43c9cd84e5e3";
const DIAMOND_DOWN: &str = "7191036a-89ce-5ea0-97d3-e5006839242b";

#[rustfmt::skip]
const INK: [(&str, [f64; 4]); 24] = [
    (PLAIN_IMAGE, [200.66, 36.83, 205.74, 39.37]),
    (SCALED_IMAGE, [196.85, 55.245, 209.55, 61.595]),
    (LOW_RES_IMAGE, [197.6606, 75.9027, 208.7393, 81.5772]),
    (UNITLESS_IMAGE, [199.39, 99.695, 207.01, 103.505]),
    (DASHED_AREA, [126.9238, 101.5238, 152.4762, 120.7262]),
    (SOLID_AREA, [50.7238, 101.5238, 76.2762, 120.7262]),
    (THICK_AREA, [88.65, 101.35, 114.55, 120.9]),
    (FILLED_AREA, [165.0238, 101.5238, 177.8762, 120.7262]),
    ("074d6431-dcfb-5140-a904-a4fc7aedc1b5", [73.1774, 82.931, 76.2762, 84.709]),
    ("19ed818d-e120-5810-a66b-4cc46a8e454f", [72.8933, 34.1014, 76.2762, 38.6842]),
    ("5b45dfe6-7c49-5032-afad-fa4c69e6c4dc", [126.9238, 34.1014, 130.1957, 38.6842]),
    ("6c5644a6-876c-5e58-bae1-a4ade637d84a", [126.9238, 67.4878, 130.1242, 69.6722]),
    (DIAMOND_DOWN, [100.5078, 68.5038, 102.6922, 71.7042]),
    ("7500659e-b5d5-5600-92cb-6b12feab780f", [50.4444, 50.4444, 51.1556, 53.4162]),
    ("7c622f2d-5f97-5b34-aa20-24f9d32eddcc", [101.0158, 38.0238, 105.5985, 41.2957]),
    (DOT_LEFT, [73.3044, 52.9844, 76.2762, 53.6956]),
    ("a7b9c2db-6941-5110-bb6e-7127f234527e", [73.0758, 67.4878, 76.2762, 69.6722]),
    ("a867a386-9b16-537b-8f25-f9ab05ed7cbb", [100.711, 83.7438, 102.489, 86.8426]),
    (ROUND_FLAG, [50.2158, 34.7933, 54.7985, 38.1762]),
    ("ae97d284-c56f-5497-9496-35a3a8cea6a3", [126.9238, 82.931, 130.0226, 84.709]),
    ("b50b9ae3-dc67-5ac6-8008-b98edd09935f", [49.911, 80.7974, 51.689, 83.8962]),
    ("c845a2c2-5ff7-5192-b431-f92c2b71a01a", [101.2444, 53.2638, 101.9556, 56.2356]),
    ("e146fdba-091a-5283-9c3a-8ec715c57927", [126.9238, 52.9844, 129.8956, 53.6956]),
    (DIAMOND_UP, [49.7078, 65.4558, 51.8922, 68.6562]),
];

/// Its bounding box reaches the title block, but its edges stay clear.
const CLEAR: [(f64, f64); 3] = [(160.0, 180.0), (160.0, 160.0), (180.0, 160.0)];

fn plotted(uuid: &str) -> [f64; 4] {
    INK.iter().find(|(id, _)| *id == uuid).unwrap().1
}

fn source() -> String {
    read_fixture(ANNOTATIONS)
}

/// The item's own text in `source`.
fn block<'a>(source: &'a str, uuid: &str) -> &'a str {
    let at = source.find(uuid).unwrap_or_else(|| panic!("no {uuid}"));
    let start = source[..at].rfind("\n\t(").unwrap() + 1;
    let end = at + source[at..].find("\n\t)\n").unwrap() + 4;
    &source[start..end]
}

/// `source` with `from` replaced by `to` in one item.
fn edited(source: &str, uuid: &str, from: &str, to: &str) -> String {
    let old = block(source, uuid);
    assert!(old.contains(from), "{from} not in {old}");
    source.replacen(old, &old.replacen(from, to, 1), 1)
}

/// `source` with another outline for a rule area.
fn with_outline(source: &str, uuid: &str, points: &[(f64, f64)]) -> String {
    let old = block(source, uuid);
    let start = old.find("(pts").unwrap();
    let end = old.find("(stroke").unwrap();
    let points: String = points
        .iter()
        .map(|(x, y)| format!("(xy {x} {y})"))
        .collect();
    let new = format!("{}(pts {points})\n{}", &old[..start], &old[end..]);
    source.replacen(old, &new, 1)
}

/// The item's ink on a page with no edges, or why it has no measurement.
fn ink(source: &str, uuid: &str) -> Result<Option<SymbolBounds>, Vec<&'static str>> {
    let tree = parse_sexp(source).unwrap();
    let node = tree
        .children()
        .unwrap()
        .iter()
        .find(|node| {
            let outline = node.find("polyline").unwrap_or(node);
            outline.find_str("uuid") == Some(uuid)
        })
        .unwrap();
    let mut plot = PlotSettings::default();
    let _ = drawing_area(Path::new("/nowhere/sheet.kicad_sch"), &tree, &mut plot);
    let far = f64::INFINITY;
    let measured = measure_layout_item(
        node,
        node.head().unwrap(),
        &[],
        (-far, -far, far, far),
        SymbolBounds::spanning((far, far), (far, far)),
        &plot,
    );
    if measured.missing.is_empty() {
        Ok(measured.bounds)
    } else {
        Err(measured.missing)
    }
}

fn assert_ink(source: &str, uuid: &str, expected: [f64; 4]) {
    let bounds = ink(source, uuid).unwrap_or_else(|why| panic!("{uuid}: {why:?}"));
    assert_bounds_near(bounds.unwrap(), expected);
}

async fn report(source: &str) -> Value {
    let sheet = Sheet::new(ANNOTATIONS).await;
    fs::write(&sheet.path, source).unwrap();
    sheet.report().await
}

#[test]
fn images_directive_labels_and_rule_areas_match_the_kicad_plot() {
    let source = source();
    for (uuid, expected) in INK {
        assert_ink(&source, uuid, expected);
    }
}

#[tokio::test]
async fn a_sheet_with_images_directive_labels_and_rule_areas_can_fit() {
    assert_complete(&report(&source()).await, INK.len(), true);
}

#[test]
fn image_sizes_follow_the_resolution_scale_and_file_version_as_in_kicad() {
    let source = source();
    for (scale, expected) in [
        ("(scale 0)", [200.66, 57.15, 205.74, 59.69]),
        ("(scale -2)", [200.66, 57.15, 205.74, 59.69]),
    ] {
        let source = edited(&source, SCALED_IMAGE, "(scale 2.5)", scale);
        assert_ink(&source, SCALED_IMAGE, expected);
    }
    // Up to version 20230121, KiCad draws every image at 300 PPI.
    let version = |version| source.replacen("(version 20260306)", version, 1);
    let legacy = version("(version 20230121)");
    assert_ink(&legacy, LOW_RES_IMAGE, [201.4643, 77.851, 204.9356, 79.629]);
    assert_ink(&legacy, UNITLESS_IMAGE, [201.93, 100.965, 204.47, 102.235]);
    let newer = version("(version 20230122)");
    let expected = plotted(LOW_RES_IMAGE);
    assert_ink(&newer, LOW_RES_IMAGE, expected);
}

/// `source` with other data in the first image.
fn with_image(source: &str, data: &str) -> String {
    let old = block(source, PLAIN_IMAGE);
    let start = old.find("(data").unwrap();
    let new = format!("{}(data \"{data}\")\n\t)", &old[..start]);
    source.replacen(old, &new, 1)
}

/// A PNG of these chunks, each with a correct checksum, in base64.
fn png(chunks: &[(&[u8; 4], &[u8])]) -> String {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, body) in chunks {
        let body = [&kind[..], body].concat();
        png.extend((body.len() as u32 - 4).to_be_bytes());
        png.extend(&body);
        png.extend(image::crc32(&body).to_be_bytes());
    }
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png)
}

/// Six by three pixels.
const HEADER: &[u8] = &[0, 0, 0, 6, 0, 0, 0, 3, 8, 2, 0, 0, 0];

fn phys(across: u32, unit: u8) -> Vec<u8> {
    [&across.to_be_bytes()[..], &across.to_be_bytes(), &[unit]].concat()
}

/// KiCad's widths for a real image of the same size, from the fixture README.
#[test]
fn an_unusable_or_repeated_resolution_is_ignored_as_in_kicad() {
    let source = source();
    let (dense, sparse, late) = (phys(11811, 1), phys(200, 1), phys(200, 1));
    for (case, width) in [
        // Only the one after the pixels.
        (vec![], 0.508),
        (vec![phys(150, 1)], 0.508),
        (vec![sparse.clone()], 30.48),
        (vec![phys(1, 0)], 0.508),
        (vec![phys(0x8000_0001, 0)], 0.508),
        (vec![dense.clone(), sparse.clone()], 0.508),
        (vec![sparse, dense], 30.48),
    ] {
        let mut chunks: Vec<(&[u8; 4], &[u8])> = vec![(b"IHDR", HEADER)];
        chunks.extend(case.iter().map(|body| (b"pHYs", &body[..])));
        chunks.extend([(b"IDAT", &[0][..]), (b"pHYs", &late[..]), (b"IEND", &[])]);
        let bounds = ink(&with_image(&source, &png(&chunks)), PLAIN_IMAGE);
        let bounds = bounds.unwrap().unwrap();
        let actual = bounds.max_x - bounds.min_x;
        assert!((actual - width).abs() < 0.001, "{case:?}: {actual}");
    }
}

/// KiCad can't open a sheet with one of these images.
#[test]
fn a_damaged_png_is_not_measured() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let source = source();
    let refused = |data: &str| {
        let why = ink(&with_image(&source, data), PLAIN_IMAGE).unwrap_err();
        assert_eq!(why, ["invalid_image_data"], "{data}");
    };
    let (header, pixels, end) = ((b"IHDR", HEADER), (b"IDAT", &[0][..]), (b"IEND", &[][..]));
    refused(&png(&[header, pixels]));
    refused(&png(&[header, end]));
    refused(&png(&[header, (b"IDAT", &[]), end]));
    refused(&png(&[pixels, end]));
    // No width, then no height.
    for side in [0, 4] {
        let mut flat = HEADER.to_vec();
        flat[side..side + 4].fill(0);
        refused(&png(&[(b"IHDR", &flat), pixels, end]));
    }
    let whole = STANDARD.decode(png(&[header, pixels, end])).unwrap();
    // Every cut, including inside a checksum, then a wrong checksum and length.
    for len in 8..whole.len() {
        refused(&STANDARD.encode(&whole[..len]));
    }
    for (at, byte) in [(19, 7), (8, 0xff)] {
        let mut damaged = whole.clone();
        damaged[at] = byte;
        refused(&STANDARD.encode(damaged));
    }
}

#[test]
fn a_directive_label_turns_with_its_justification_and_grows_with_its_length() {
    let source = source();
    let down = edited(&source, DIAMOND_UP, "justify left", "justify right");
    assert_ink(&down, DIAMOND_UP, [49.7078, 68.5038, 51.8922, 71.7042]);
    let up = edited(&source, DIAMOND_DOWN, "justify right", "justify left");
    assert_ink(&up, DIAMOND_DOWN, [100.5078, 65.4558, 102.6922, 68.6562]);
    let long = edited(&source, ROUND_FLAG, "(length 2.54)", "(length 5.08)");
    assert_ink(&long, ROUND_FLAG, [50.2158, 32.4358, 54.7985, 38.1762]);
    let tagged = edited(&source, DIAMOND_UP, "(netclass_flag", "(directive_label");
    let expected = plotted(DIAMOND_UP);
    assert_ink(&tagged, DIAMOND_UP, expected);
}

#[test]
fn a_directive_label_draws_its_flag_with_the_pen_of_its_text() {
    let source = source();
    let font = "(size 1.27 1.27)";
    for (uuid, style, expected) in [
        (
            DIAMOND_UP,
            "(size 1.27 1.27) (bold yes)",
            [49.657, 65.405, 51.943, 68.707],
        ),
        (
            ROUND_FLAG,
            "(size 1.27 1.27) (thickness 0.3)",
            [50.142, 34.7933, 54.7985, 38.25],
        ),
        // No thinner than KiCad's least pen, 0.0847.
        (
            DIAMOND_UP,
            "(size 0.2 0.2)",
            [49.7416, 65.4896, 51.8584, 68.6223],
        ),
    ] {
        assert_ink(&edited(&source, uuid, font, style), uuid, expected);
    }
    let bare = edited(&source, ROUND_FLAG, "(length 2.54)", "");
    let bare = edited(&bare, ROUND_FLAG, "(shape round)", "");
    assert_ink(&bare, ROUND_FLAG, plotted(ROUND_FLAG));
}

/// `source` with the round flag's field renamed and shown with its name.
fn with_shown_name(source: &str, name: &str) -> String {
    let source = edited(source, ROUND_FLAG, "(show_name no)", "(show_name yes)");
    edited(&source, ROUND_FLAG, "\"Netclass\"", &format!("\"{name}\""))
}

/// `source` with the round flag turned into another kind of label.
fn as_label(source: &str, kind: &str) -> String {
    let source = edited(
        source,
        ROUND_FLAG,
        "(netclass_flag \"\"",
        &format!("({kind} \"A\""),
    );
    let source = edited(&source, ROUND_FLAG, "(length 2.54)", "");
    let shape = if kind == "label" { "" } else { "(shape input)" };
    edited(&source, ROUND_FLAG, "(shape round)", shape)
}

const NETCLASS_NAME: &str = "netclass_field_name_not_measured";

/// KiCad draws `Net Class: HV` for each of these in English and `Netzklasse: HV` in
/// German.
#[test]
fn a_shown_netclass_name_is_not_measured() {
    let source = source();
    // Restated here, so that dropping a name from the tool's list fails.
    for name in [
        "Netclass",
        "Net Class",
        "Classe de xarxa",
        "Netklasse",
        "Netzklasse",
        "Clase de red",
        "Verkkoluokka",
        "Classe d'Equipot",
        "Kelas Net",
        "Nettklasse",
        "Klasy sieci",
        "Classes da rede",
        "Classe de Rede",
    ] {
        let shown = with_shown_name(&source, name);
        assert_eq!(ink(&shown, ROUND_FLAG), Err(vec![NETCLASS_NAME]), "{name}");
        for kind in ["label", "global_label", "hierarchical_label"] {
            let label = as_label(&shown, kind);
            let why = format!("{kind} {name}");
            assert_eq!(ink(&label, ROUND_FLAG), Err(vec![NETCLASS_NAME]), "{why}");
        }
    }
    assert_eq!(
        ink(&with_shown_name(&source, "网络类"), ROUND_FLAG),
        Err(vec!["unsupported_glyph"])
    );
    // Block-order previews refuse such a label too.
    let label = as_label(&with_shown_name(&source, "Netclass"), "label");
    let tree = parse_sexp(&label).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let page = SheetBounds::new(&copy_fixture(dir.path(), ANNOTATIONS), &tree).unwrap();
    let label = tree.find("label").unwrap();
    assert_eq!(page.item(label, &[]), Err(NETCLASS_NAME));
    // KiCad draws the name even when the field is empty, and nothing when it is hidden.
    let shown = with_shown_name(&source, "Netclass");
    let empty = edited(&shown, ROUND_FLAG, "\"HV\"", "\"\"");
    assert_eq!(ink(&empty, ROUND_FLAG), Err(vec![NETCLASS_NAME]));
    let hidden = edited(
        &shown,
        ROUND_FLAG,
        "(show_name yes)",
        "(show_name yes) (hide yes)",
    );
    assert!(ink(&hidden, ROUND_FLAG).is_ok());
    // Any other name is drawn as saved, in every language.
    assert_ink(
        &with_shown_name(&source, "Other"),
        ROUND_FLAG,
        [50.2158, 34.7933, 61.4509, 38.1762],
    );
}

/// In KiCad's plot the field passes the right frame, at x = 285.0022, by 0.5975 in
/// English and 1.5047 in German. `Netclass: HV` would stay inside it.
#[tokio::test]
async fn a_shown_netclass_name_past_the_frame_does_not_fit() {
    let source = edited(
        &source(),
        ROUND_FLAG,
        "(at 50.8 38.1 0)",
        "(at 268.3 38.1 0)",
    );
    let field = "(at 52.324 35.56 0)";
    let source = edited(&source, ROUND_FLAG, field, "(at 272.3 35.56 0)");
    let flag = with_shown_name(&source, "Netclass");
    let label = as_label(&with_shown_name(&source, "Net Class"), "label");
    for source in [flag, label] {
        let body = report(&source).await;
        assert_eq!(body["fits"], Value::Null, "{body}");
        assert_eq!(body["findings"], json!([]), "{body}");
        assert_eq!(body["unmeasured"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(body["unmeasured"][0]["uuid"], ROUND_FLAG, "{body}");
        assert_eq!(body["unmeasured"][0]["reason"], NETCLASS_NAME, "{body}");
    }
}

#[test]
fn a_rule_area_without_an_outline_draws_only_its_fill() {
    let source = source();
    let bare = |uuid, width| edited(&source, uuid, width, "(width -1)");
    let filled = bare(FILLED_AREA, "(width 0)");
    assert_ink(&filled, FILLED_AREA, [165.1, 101.6, 177.8, 120.65]);
    let empty = bare(THICK_AREA, "(width 0.5)");
    let red = "(type solid) (color 255 0 0 1)";
    // An outline fill has the outline's colour, and one without a colour is
    // transparent. KiCad 10 draws no hatching in a rule area.
    for (stroke, fill, shows) in [
        ("(type solid)", "(type none)", false),
        ("(type solid)", "(type hatch)", false),
        ("(type solid)", "(type color)", false),
        ("(type solid)", "(type color) (color 0 0 0 0)", false),
        ("(type solid)", "(type color) (color 255 0 0 1)", true),
        ("(type solid)", "(type outline)", false),
        (red, "(type outline)", true),
    ] {
        let source = edited(&empty, THICK_AREA, "(type none)", fill);
        let source = edited(&source, THICK_AREA, "(type solid)", stroke);
        let expected = shows.then_some([88.9, 101.6, 114.3, 120.65]);
        match (ink(&source, THICK_AREA).unwrap(), expected) {
            (Some(bounds), Some(expected)) => assert_bounds_near(bounds, expected),
            (bounds, expected) => assert!(bounds.is_none() && expected.is_none(), "{fill}"),
        }
    }
}

/// Each case changes one item. `Some` holds its left overflow and whether it enters the
/// title block, or `None` when it fits.
#[tokio::test]
async fn images_directive_labels_and_rule_areas_can_conflict_with_the_page() {
    let source = source();
    let moved = |uuid, from, to| edited(&source, uuid, from, to);
    let outline = |uuid, points: &[(f64, f64)]| with_outline(&source, uuid, points);
    let field = moved(ROUND_FLAG, "(at 50.8 38.1 0)", "(at 174 168.9 0)");
    let step = [
        (150.0, 150.0),
        (180.0, 150.0),
        (180.0, 160.0),
        (170.0, 160.0),
        (170.0, 180.0),
        (150.0, 180.0),
    ];
    for (case, uuid, source, expected) in [
        (
            "image",
            PLAIN_IMAGE,
            moved(PLAIN_IMAGE, "(at 203.2 38.1)", "(at 14 38.1)"),
            Some((0.54, false)),
        ),
        (
            "image over the title block",
            PLAIN_IMAGE,
            moved(PLAIN_IMAGE, "(at 203.2 38.1)", "(at 200 180)"),
            Some((0.0, true)),
        ),
        (
            "dot",
            DOT_LEFT,
            moved(DOT_LEFT, "(at 76.2 53.34 90)", "(at 14.8 53.34 90)"),
            Some((0.0956, false)),
        ),
        (
            "ring stroke",
            ROUND_FLAG,
            moved(ROUND_FLAG, "(at 50.8 38.1 0)", "(at 176.6 168.14 0)"),
            Some((0.0, true)),
        ),
        (
            "ring clear of the corner",
            ROUND_FLAG,
            moved(ROUND_FLAG, "(at 50.8 38.1 0)", "(at 176.55 168.14 0)"),
            None,
        ),
        (
            "field alone",
            ROUND_FLAG,
            edited(
                &field,
                ROUND_FLAG,
                "(at 52.324 35.56 0)",
                "(at 175.524 166.36 0)",
            ),
            Some((0.0, true)),
        ),
        (
            "closing edge",
            SOLID_AREA,
            outline(
                SOLID_AREA,
                &[(170.0, 180.0), (172.0, 160.0), (185.0, 160.0)],
            ),
            Some((0.0, true)),
        ),
        (
            "closing edge, clear",
            SOLID_AREA,
            outline(SOLID_AREA, &CLEAR),
            None,
        ),
        (
            "dashed step around the corner",
            DASHED_AREA,
            outline(DASHED_AREA, &step),
            None,
        ),
    ] {
        let body = report(&source).await;
        let Some((left, intrudes)) = expected else {
            assert_complete(&body, INK.len(), true);
            continue;
        };
        assert_complete(&body, INK.len(), false);
        assert_eq!(
            body["findings"].as_array().unwrap().len(),
            1,
            "{case}: {body}"
        );
        let finding = &body["findings"][0];
        assert_eq!(finding["uuid"], uuid, "{case}");
        near(&finding["frame_overflow_mm"]["left"], left);
        assert_eq!(finding["title_block_intrusion"], intrudes, "{case}");
    }
}

#[tokio::test]
async fn what_the_plot_does_not_settle_stays_unmeasured() {
    let source = source();
    for (reason, source) in [
        // The first bytes of a JPEG, then base64 that ends early, then no base64.
        (
            "image_format_not_measured",
            with_image(&source, "/9j/4AAQSkZJRg=="),
        ),
        (
            "invalid_image_data",
            with_image(&source, "iVBORw0KGgoAAAANSUhEUgAAADwAAAAe"),
        ),
        ("invalid_image_data", with_image(&source, "iVBORw0KGgo=")),
        ("invalid_image_data", with_image(&source, "?")),
        (
            "directive_label_text_not_measured",
            edited(
                &source,
                DIAMOND_UP,
                "(netclass_flag \"\"",
                "(netclass_flag \"NAME\"",
            ),
        ),
        (
            "invalid_item_geometry",
            edited(&source, DIAMOND_UP, "(shape diamond)", "(shape input)"),
        ),
        (
            "invalid_item_geometry",
            edited(&source, DIAMOND_UP, "(length 2.54)", "(length long)"),
        ),
        (
            "invalid_item_geometry",
            edited(&source, SCALED_IMAGE, "(scale 2.5)", "(scale big)"),
        ),
        (
            "invalid_item_geometry",
            with_outline(&source, SOLID_AREA, &[(60.0, 60.0), (70.0, 60.0)]),
        ),
        // KiCad would draw the last of several outlines.
        (
            "invalid_item_geometry",
            edited(
                &source,
                SOLID_AREA,
                "(polyline",
                "(polyline (pts (xy 60 60) (xy 70 60) (xy 70 70)))\n\t\t(polyline",
            ),
        ),
        (
            "patterned_geometry_not_measured",
            with_outline(&source, DASHED_AREA, &CLEAR),
        ),
        (
            "shape_title_block_intersection_not_measured",
            with_outline(&source, FILLED_AREA, &CLEAR),
        ),
    ] {
        let body = report(&source).await;
        assert_eq!(body["fits"], Value::Null, "{reason}: {body}");
        assert_eq!(body["findings"], json!([]), "{reason}: {body}");
        assert_eq!(body["unmeasured"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(body["unmeasured"][0]["reason"], reason, "{body}");
    }
}

/// KiCad 10 saves a new directive label's fields in italics.
#[tokio::test]
async fn an_italic_directive_field_still_lets_the_flag_overflow() {
    let source = source();
    let field = "(size 1.27 1.27)\n\t\t\t\t)\n\t\t\t\t(justify left)";
    let italic = field.replacen("\n", "\n\t\t\t\t\t(italic yes)\n", 1);
    let source = edited(&source, ROUND_FLAG, field, &italic);
    let body = report(&source).await;
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert_eq!(body["unmeasured"][0]["reason"], "unsupported_text_style");
    let body = report(&edited(
        &source,
        ROUND_FLAG,
        "(at 50.8 38.1 0)",
        "(at 12 38.1 0)",
    ))
    .await;
    assert_eq!(body["fits"], false, "{body}");
    near(
        &finding(&body, ROUND_FLAG)["frame_overflow_mm"]["left"],
        0.5842,
    );
}

#[tokio::test]
async fn project_text_settings_are_measured_for_directive_labels() {
    let sheet = Sheet::new(ANNOTATIONS).await;
    // One label has no field, so only its flag depends on the pen.
    let whole = source();
    let old = block(&whole, DIAMOND_UP);
    let bare = format!("{}\n\t)", &old[..old.find("\n\t\t(property").unwrap()]);
    fs::write(&sheet.path, whole.replacen(old, &bare, 1)).unwrap();
    sheet.set_project(json!({ "drawing": { "default_line_thickness": 8.0 } }));
    let body = sheet.report().await;
    assert_eq!(body["unmeasured"], json!([]), "{body}");
    assert_eq!(body["fits"], true, "{body}");
    let rect_uuid = "074d6431-dcfb-5140-a904-a4fc7aedc1b5";
    let rect_tree = parse_sexp(&source()).unwrap();
    let rect_node = rect_tree
        .find_all("netclass_flag")
        .into_iter()
        .find(|n| item_uuid(n) == Some(rect_uuid))
        .unwrap();
    let far_title = SymbolBounds::spanning(
        (f64::INFINITY, f64::INFINITY),
        (f64::INFINITY, f64::INFINITY),
    );
    let frame = (
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::INFINITY,
    );
    let m = measure_layout_item(
        rect_node,
        "netclass_flag",
        &[],
        frame,
        far_title,
        &plot_settings(json!({ "drawing": { "default_line_thickness": 8.0 } })),
    );
    assert!(m.missing.is_empty(), "{:?}", m.missing);
    // KiCad 10.0.9 SVG for RECT_RIGHT at 8 mil (0.2032 mm).
    let b = m.bounds.unwrap();
    for (got, expected) in [b.min_x, b.min_y, b.max_x, b.max_y]
        .into_iter()
        .zip([73.152, 82.9056, 76.3016, 84.7344])
    {
        assert!((got - expected).abs() < 0.005, "{b:?} vs {expected}");
    }
    let source_ov = edited(&source(), ROUND_FLAG, "\"HV\"", "\"~{HV}\"");
    fs::write(&sheet.path, &source_ov).unwrap();
    sheet.set_project(json!({ "drawing": { "overbar_offset_ratio": 1.5 } }));
    let body = sheet.report().await;
    assert_eq!(body["unmeasured"], json!([]), "{body}");
    assert_eq!(body["fits"], true, "{body}");
}

#[test]
fn a_project_does_not_hide_an_old_file_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path(), ANNOTATIONS);
    fs::write(path.with_extension("kicad_pro"), "{}").unwrap();
    let old = source().replacen("(version 20260306)", "(version 20230121)", 1);
    let mut plot = PlotSettings::default();
    let _ = drawing_area(&path, &parse_sexp(&old).unwrap(), &mut plot);
    assert!(plot.legacy_image_size);
}

#[test]
fn block_order_previews_still_refuse_images_directive_labels_and_rule_areas() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path(), ANNOTATIONS);
    let old_tag = edited(&source(), DIAMOND_UP, "(netclass_flag", "(directive_label");
    let tree = parse_sexp(&old_tag).unwrap();
    let page = SheetBounds::new(&path, &tree).unwrap();
    let mut refused = BTreeMap::new();
    for item in tree.children().unwrap() {
        if let Err(reason) = page.item(item, &[]) {
            assert_eq!(reason, "unsupported_item_type");
            *refused.entry(item.head().unwrap()).or_insert(0) += 1;
        }
    }
    let expected = [
        ("directive_label", 1),
        ("image", 4),
        ("netclass_flag", 15),
        ("rule_area", 4),
    ];
    assert_eq!(refused, BTreeMap::from(expected));
}
