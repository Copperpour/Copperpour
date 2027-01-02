//! The board renderer against a real kicad-cli 10.0.8 PCB plot; its README
//! gives the geometry the tests rest on.

use copperpour_render::{
    BOARD_MARGIN_MM, BoardPicture, Region, RegionRefusal, Rendered, svg_board_to_png,
};

const PLOT: &[u8] =
    include_bytes!("../../copperpour-core/tests/fixtures/drc_ownership_j1_front_kicad10.svg");
const OUTLINE: Region = Region {
    x_min: 120.0,
    y_min: 56.5,
    x_max: 160.0,
    y_max: 100.0,
};
const GROUND: [u8; 3] = [0, 16, 35];
const SILKSCREEN: [u8; 3] = [0xF2, 0xED, 0xA1];
const PICTURE: BoardPicture = BoardPicture {
    outline: Some(OUTLINE),
    region: None,
    mirrored: false,
    ground: GROUND,
};

fn pixels(rendered: &Rendered) -> image::RgbImage {
    image::load_from_memory(&rendered.png).unwrap().to_rgb8()
}

fn refusal(picture: &BoardPicture, svg: &[u8]) -> RegionRefusal {
    let error = svg_board_to_png(svg, 100, picture).unwrap_err();
    *error.downcast_ref::<RegionRefusal>().expect("a refusal")
}

/// At 20 px per mm, the silkscreen line from (125, 60) to (135, 60) is 200 px
/// long, 100 px from the outline's left edge and 70 px from its top.
#[test]
fn a_region_is_drawn_in_board_mm_and_mirrored_from_the_back() {
    let region = Some(OUTLINE);
    let front = svg_board_to_png(PLOT, 800, &BoardPicture { region, ..PICTURE }).unwrap();
    assert_eq!(front.region, Some(OUTLINE));
    assert_eq!((front.width_px, front.height_px), (800, 870));
    let drawn = pixels(&front);
    for (x, colour) in [
        (95, GROUND),
        (105, SILKSCREEN),
        (295, SILKSCREEN),
        (305, GROUND),
    ] {
        assert_eq!(drawn.get_pixel(x, 70).0, colour, "at {x}");
    }

    let back = BoardPicture {
        region,
        mirrored: true,
        ..PICTURE
    };
    let back = svg_board_to_png(PLOT, 800, &back).unwrap();
    assert_eq!(back.region, Some(OUTLINE));
    let drawn = pixels(&back);
    for (x, colour) in [
        (495, GROUND),
        (505, SILKSCREEN),
        (695, SILKSCREEN),
        (705, GROUND),
    ] {
        assert_eq!(drawn.get_pixel(x, 70).0, colour, "mirrored, at {x}");
    }
}

/// The outline's pen reaches 0.025 mm past it.
#[test]
fn a_whole_board_is_everything_plotted_with_a_margin() {
    let expected = OUTLINE.grown(0.025 + BOARD_MARGIN_MM);
    for outline in [Some(OUTLINE), None] {
        let whole = svg_board_to_png(PLOT, 400, &BoardPicture { outline, ..PICTURE }).unwrap();
        let drawn = whole.region.unwrap();
        for (drawn, expected) in [
            (drawn.x_min, expected.x_min),
            (drawn.y_min, expected.y_min),
            (drawn.x_max, expected.x_max),
            (drawn.y_max, expected.y_max),
        ] {
            assert!((drawn - expected).abs() < 1e-3, "{drawn} for {expected}");
        }
    }
}

/// Plotted without Edge.Cuts, most of a board can be empty.
#[test]
fn a_region_is_on_the_board_up_to_its_outline_and_off_it_beyond() {
    let outline = Some(Region {
        x_min: 100.0,
        ..OUTLINE
    });
    let region = Some(Region {
        x_min: 102.0,
        y_min: 70.0,
        x_max: 112.0,
        y_max: 80.0,
    });
    let empty = BoardPicture {
        outline,
        region,
        ..PICTURE
    };
    let drawn = svg_board_to_png(PLOT, 100, &empty).unwrap();
    assert_eq!(drawn.region, region);
    assert!(pixels(&drawn).pixels().all(|pixel| pixel.0 == GROUND));

    // Half of this one is past the outline.
    let over_the_edge = Some(Region {
        x_min: 155.0,
        x_max: 165.0,
        ..OUTLINE
    });
    let picture = BoardPicture {
        region: over_the_edge,
        ..PICTURE
    };
    let drawn = svg_board_to_png(PLOT, 100, &picture).unwrap();
    assert_eq!(drawn.region, over_the_edge);

    let off = refusal(&BoardPicture { region, ..PICTURE }, PLOT);
    assert!(matches!(off, RegionRefusal::OffBoard { .. }), "{off:?}");
    assert!(off.to_string().contains("x 120.0 to 160.0"), "{off}");
}

#[test]
fn a_plot_of_nothing_without_an_outline_is_refused() {
    let nothing = br#"<svg xmlns="http://www.w3.org/2000/svg" width="297mm" height="210mm"/>"#;
    let picture = BoardPicture {
        outline: None,
        ..PICTURE
    };
    assert_eq!(refusal(&picture, nothing), RegionRefusal::Empty);
}
