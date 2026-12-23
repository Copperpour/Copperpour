//! The renderer against a real kicad-cli 10.0.5 schematic export — the
//! fixture is verbatim `kicad-cli sch export svg` output (stroke-font paths
//! plus opacity-0 searchability text), which is exactly the input the
//! visual-feedback tools feed it.

use copperpour_render::{Region, diff_pngs, svg_region_to_png, svg_to_png};

const KICAD_SVG: &[u8] = include_bytes!("fixtures/placement_fixture.svg");

#[test]
fn a_real_kicad_cli_export_renders() {
    let out = svg_to_png(KICAD_SVG, 1600).expect("real exports must render");
    assert_eq!(out.width_px, 1600);
    assert!(out.height_px > 0);
    // A schematic render is not a blank page: some pixels differ from the
    // white ground.
    let img = image::load_from_memory(&out.png).unwrap().to_rgba8();
    let non_white = img.pixels().filter(|p| p.0 != [255, 255, 255, 255]).count();
    assert!(non_white > 1000, "only {non_white} non-white pixels");
}

/// A region at the whole sheet's scale is the same pixels cut from the whole.
#[test]
fn a_region_is_that_part_of_the_whole_sheet() {
    // Pixels 1000 to 1500 across and 600 to 1100 down of the sheet at 2970 px,
    // about 100 to 150 mm and 60 to 110 mm. No string crosses their edge, so
    // the region is drawn as asked.
    let mm = |px: f64| px * 297.0022 / 2970.0;
    let asked = Region {
        x_min: mm(1000.0),
        y_min: mm(600.0),
        x_max: mm(1500.0),
        y_max: mm(1100.0),
    };
    let region = svg_region_to_png(KICAD_SVG, 500, asked).unwrap();
    assert_eq!(region.region, Some(asked));
    assert_eq!((region.width_px, region.height_px), (500, 500));

    let whole = svg_to_png(KICAD_SVG, 2970).unwrap();
    let whole = image::load_from_memory(&whole.png).unwrap();
    let mut cut = std::io::Cursor::new(Vec::new());
    whole
        .crop_imm(1000, 600, 500, 500)
        .write_to(&mut cut, image::ImageFormat::Png)
        .unwrap();
    let diff = diff_pngs(cut.get_ref(), &region.png).unwrap();
    assert!(diff.content_pixels > 1000, "{diff:?}");
    // The offsets round apart by less than a pixel, which can flip a sample.
    assert!(diff.changed_pct_of_content < 0.1, "{diff:?}");
}

#[test]
fn rendering_twice_is_byte_identical() {
    // Same-machine smoke test; the cross-OS CI hash comparison is the real
    // determinism gate.
    let a = svg_to_png(KICAD_SVG, 800).unwrap();
    let b = svg_to_png(KICAD_SVG, 800).unwrap();
    assert_eq!(a.png, b.png);
    let diff = diff_pngs(&a.png, &b.png).unwrap();
    assert_eq!(diff.changed_pixels, 0);
}
