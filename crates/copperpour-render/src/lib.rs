//! Deterministic SVG rasterization for Copperpour's visual-feedback tools.
//!
//! Determinism is the design constraint, not a nice-to-have: rendered PNGs
//! become stored visual baselines that are compared pixel-for-pixel across
//! machines and sessions. Two rules follow. The renderer versions are pinned
//! exactly in the workspace manifest, and **no system font is ever
//! consulted** — the font database starts empty, so a schematic SVG that
//! depends on text elements (rather than KiCad's stroke-font path data)
//! fails loudly instead of rendering differently on every machine.

use anyhow::{Context, Result, bail};
use resvg::{tiny_skia, usvg, usvg::roxmltree};

/// Identity of the rendering stack, stored in every visual baseline and
/// compared before a baseline diff is trusted. The version half MUST move
/// with the exact pins in the workspace manifest — a resvg bump that changes
/// antialiasing by one ulp per edge would otherwise read as design drift.
pub const RENDERER_ID: &str = "resvg-0.51.0";

/// A rasterized image plus the facts a caller reports about it.
#[derive(Debug)]
pub struct Rendered {
    /// Encoded PNG bytes.
    pub png: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    /// The rectangle drawn, of a sheet's region or of a board.
    pub region: Option<Region>,
    /// The box of a board's outline and everything plotted of it.
    pub board: Option<Region>,
}

/// The widest render, and the tallest of a region or a board, in pixels.
const MAX_SIDE_PX: u32 = 8192;

/// usvg resolves the millimetres kicad-cli gives a sheet's size in at 96 dpi.
const PX_PER_MM: f64 = 96.0 / 25.4;

/// White ground: schematic renders are compared as opaque images so alpha
/// differences cannot masquerade as "no change".
const GROUND: tiny_skia::Color = tiny_skia::Color::WHITE;

/// Room around a string's strokes, in mm: half the pen, and a little paper.
const STRING_MARGIN_MM: f64 = 0.2;

/// A rectangle of a sheet or a board, in its own millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x_min: f64,
    pub y_min: f64,
    pub x_max: f64,
    pub y_max: f64,
}

impl Region {
    fn intersection(self, other: Self) -> Option<Self> {
        let shared = Self {
            x_min: self.x_min.max(other.x_min),
            y_min: self.y_min.max(other.y_min),
            x_max: self.x_max.min(other.x_max),
            y_max: self.y_max.min(other.y_max),
        };
        (shared.x_min < shared.x_max && shared.y_min < shared.y_max).then_some(shared)
    }

    /// This rectangle with `margin` mm more on every side.
    pub fn grown(self, margin: f64) -> Self {
        Self {
            x_min: self.x_min - margin,
            y_min: self.y_min - margin,
            x_max: self.x_max + margin,
            y_max: self.y_max + margin,
        }
    }

    /// Whether all of `other` is in this rectangle.
    pub fn contains(self, other: Self) -> bool {
        self.union(other) == self
    }

    fn union(self, other: Self) -> Self {
        Self {
            x_min: self.x_min.min(other.x_min),
            y_min: self.y_min.min(other.y_min),
            x_max: self.x_max.max(other.x_max),
            y_max: self.y_max.max(other.y_max),
        }
    }

    fn area(self) -> f64 {
        (self.x_max - self.x_min) * (self.y_max - self.y_min)
    }
}

/// Why a sheet or a board cannot give the region asked for. It is the caller's to
/// correct, unlike an SVG that does not render.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RegionRefusal {
    OffSheet {
        width_mm: f64,
        height_mm: f64,
    },
    OffBoard {
        board: Region,
    },
    /// No outline, and the plotted layers draw nothing.
    Empty,
    TooTall {
        height_px: f64,
    },
}

impl std::fmt::Display for RegionRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OffSheet {
                width_mm,
                height_mm,
            } => write!(
                formatter,
                "lies outside the {width_mm:.1} x {height_mm:.1} mm sheet"
            ),
            Self::OffBoard { board } => write!(
                formatter,
                "lies outside the board and everything plotted: x {:.1} to {:.1}, \
                 y {:.1} to {:.1} mm",
                board.x_min, board.x_max, board.y_min, board.y_max
            ),
            Self::Empty => write!(
                formatter,
                "the board has no outline and these layers draw nothing"
            ),
            Self::TooTall { height_px } => write!(
                formatter,
                "would be {height_px:.0} px tall, over the {MAX_SIDE_PX} px limit; lower \
                 width_px or widen the region"
            ),
        }
    }
}

impl std::error::Error for RegionRefusal {}

/// Rasterize SVG bytes to a PNG at the given pixel width (height follows the
/// SVG's aspect ratio).
///
/// Refuses an SVG containing VISIBLE `<text>` elements: with an empty fontdb
/// they would render differently per machine. kicad-cli schematic exports
/// draw all visible text as stroke-font path data and pair it with
/// `opacity="0"` text elements for searchability; those render nothing by
/// construction and are allowed (verified against real 10.0.5 exports:
/// every text element carries opacity="0" stroke-opacity="0").
pub fn svg_to_png(svg: &[u8], width_px: u32) -> Result<Rendered> {
    let tree = parse_svg(svg, width_px)?;
    let size = tree.size();
    let scale = width_px as f32 / size.width();
    let height_px = (size.height() * scale).round().max(1.0) as u32;
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    paint(&tree, transform, width_px, height_px, GROUND)
}

/// Rasterize one region of a kicad-cli schematic export at the given pixel
/// width, as [`svg_to_png`] does the whole sheet.
///
/// The region is cut to the sheet, then grown to hold whole every string that
/// was at least half inside it: a string the edge cuts reads as a shorter
/// word. Any other string is still cut there. [`Rendered::region`] is the
/// result. A region the sheet cannot give fails
/// with a downcastable [`RegionRefusal`].
pub fn svg_region_to_png(svg: &[u8], width_px: u32, region: Region) -> Result<Rendered> {
    let tree = parse_svg(svg, width_px)?;
    let sheet = Region {
        x_min: 0.0,
        y_min: 0.0,
        x_max: f64::from(tree.size().width()) / PX_PER_MM,
        y_max: f64::from(tree.size().height()) / PX_PER_MM,
    };
    let asked = sheet.intersection(region).ok_or(RegionRefusal::OffSheet {
        width_mm: sheet.x_max,
        height_mm: sheet.y_max,
    })?;
    let drawn = with_whole_strings(svg, asked)?;
    paint_region(&tree, width_px, drawn, false, GROUND)
}

/// Room left around a whole board, in mm.
pub const BOARD_MARGIN_MM: f64 = 2.0;

/// The rectangle of a board that [`svg_board_to_png`] draws.
#[derive(Clone, Copy, Debug)]
pub enum Frame {
    /// The outline and everything plotted, with [`BOARD_MARGIN_MM`] around it.
    Board,
    /// A region, grown for text as in [`svg_region_to_png`]. One wholly outside
    /// the box around the outline and the plot fails with
    /// [`RegionRefusal::OffBoard`].
    Part(Region),
    /// This rectangle whatever is in it, to lie pixel on pixel with an earlier
    /// picture of it.
    Exact(Region),
}

/// What [`svg_board_to_png`] draws of a PCB plot, and how.
#[derive(Clone, Copy, Debug)]
pub struct BoardPicture {
    /// The box of the board's outline, which the plotted layers need not draw.
    pub outline: Option<Region>,
    pub frame: Frame,
    /// Turned left to right, as the board looks from the back.
    pub mirrored: bool,
    /// The colour under the plot: red, green and blue.
    pub ground: [u8; 3],
}

/// Rasterize a kicad-cli PCB plot at the given pixel width. The plot is on the
/// board's own page, so its millimetres are the board file's. A plot of nothing,
/// of a board without an outline, fails with [`RegionRefusal::Empty`] unless the
/// frame is exact.
pub fn svg_board_to_png(svg: &[u8], width_px: u32, picture: &BoardPicture) -> Result<Rendered> {
    let tree = parse_svg(svg, width_px)?;
    let mm = |px: f32| f64::from(px) / PX_PER_MM;
    let plotted = tree.root().abs_stroke_bounding_box().map(|plot| Region {
        x_min: mm(plot.left()),
        y_min: mm(plot.top()),
        x_max: mm(plot.right()),
        y_max: mm(plot.bottom()),
    });
    let board = [picture.outline, plotted]
        .into_iter()
        .flatten()
        .reduce(Region::union);
    let drawn = match (picture.frame, board) {
        (Frame::Exact(region), _) => region,
        (_, None) => bail!(RegionRefusal::Empty),
        (Frame::Board, Some(board)) => board.grown(BOARD_MARGIN_MM),
        (Frame::Part(region), Some(board)) if board.intersection(region).is_some() => {
            with_whole_strings(svg, region)?
        }
        (Frame::Part(_), Some(board)) => bail!(RegionRefusal::OffBoard { board }),
    };
    let [red, green, blue] = picture.ground;
    let ground = tiny_skia::Color::from_rgba8(red, green, blue, u8::MAX);
    let mut rendered = paint_region(&tree, width_px, drawn, picture.mirrored, ground)?;
    rendered.board = board;
    Ok(rendered)
}

/// `asked`, grown to hold every string that is at least half inside it.
fn with_whole_strings(svg: &[u8], asked: Region) -> Result<Region> {
    let strings = string_boxes(svg)?.into_iter().filter(|string| {
        string
            .intersection(asked)
            .is_some_and(|inside| 2.0 * inside.area() >= string.area())
    });
    Ok(strings.fold(asked, Region::union))
}

/// Paint `drawn` over the whole picture.
fn paint_region(
    tree: &usvg::Tree,
    width_px: u32,
    drawn: Region,
    mirrored: bool,
    ground: tiny_skia::Color,
) -> Result<Rendered> {
    let px_per_mm = f64::from(width_px) / (drawn.x_max - drawn.x_min);
    let height_px = ((drawn.y_max - drawn.y_min) * px_per_mm).round().max(1.0);
    if height_px > f64::from(MAX_SIDE_PX) {
        bail!(RegionRefusal::TooTall { height_px });
    }
    let scale = (px_per_mm / PX_PER_MM) as f32;
    // Mirrored, the region's right edge is the picture's left one.
    let (x_scale, left) = if mirrored {
        (-scale, drawn.x_max)
    } else {
        (scale, drawn.x_min)
    };
    let transform = tiny_skia::Transform::from_scale(x_scale, scale).pre_translate(
        (-left * PX_PER_MM) as f32,
        (-drawn.y_min * PX_PER_MM) as f32,
    );
    let mut rendered = paint(tree, transform, width_px, height_px as u32, ground)?;
    rendered.region = Some(drawn);
    Ok(rendered)
}

/// Rasterize everything an SVG draws, on its page or off it, with the longer
/// side `side_px` long. `kicad-cli pcb diff` draws on an A3 page whatever the
/// board's size.
pub fn svg_drawing_to_png(svg: &[u8], side_px: u32) -> Result<Rendered> {
    let tree = parse_svg(svg, side_px)?;
    let drawn = tree
        .root()
        .abs_stroke_bounding_box()
        .context("SVG draws nothing")?;
    let scale = side_px as f32 / drawn.width().max(drawn.height());
    let pixels = |length: f32| (length * scale).round().max(1.0) as u32;
    let transform =
        tiny_skia::Transform::from_scale(scale, scale).pre_translate(-drawn.left(), -drawn.top());
    paint(
        &tree,
        transform,
        pixels(drawn.width()),
        pixels(drawn.height()),
        GROUND,
    )
}

/// The box of each string on the sheet, from its strokes: kicad-cli draws a
/// string as paths in absolute coordinates inside `<g class="stroked-text">`.
/// An overbar in an outline font ends that group early, and with it the
/// string's box.
fn string_boxes(svg: &[u8]) -> Result<Vec<Region>> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = roxmltree::Document::parse_with_options(std::str::from_utf8(svg)?, options)?;
    let strings = document
        .descendants()
        .filter(|node| node.attribute("class") == Some("stroked-text"));
    Ok(strings
        .filter_map(|string| {
            string
                .children()
                .filter_map(|path| path.attribute("d"))
                .flat_map(path_points)
                .map(|(x, y)| {
                    let point = Region {
                        x_min: x,
                        y_min: y,
                        x_max: x,
                        y_max: y,
                    };
                    point.grown(STRING_MARGIN_MM)
                })
                .reduce(Region::union)
        })
        .collect())
}

/// The points of a path of absolute `M` and `L` commands.
fn path_points(d: &str) -> Vec<(f64, f64)> {
    let numbers: Vec<f64> = d
        .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .filter_map(|number| number.parse().ok())
        .collect();
    let (points, _) = numbers.as_chunks();
    points.iter().map(|&[x, y]| (x, y)).collect()
}

fn parse_svg(svg: &[u8], width_px: u32) -> Result<usvg::Tree> {
    if width_px == 0 || width_px > MAX_SIDE_PX {
        bail!("width_px must be 1..={MAX_SIDE_PX}, got {width_px}");
    }

    let options = usvg::Options::default();
    let resolvers = usvg::Resolvers::default();
    let tree = usvg::Tree::from_data(svg, &options, &resolvers).context("SVG did not parse")?;

    // usvg resolves text during parsing against the (empty) font resolver.
    // A VISIBLE text node is a determinism hazard; refuse it. Invisible
    // (opacity 0) text, which kicad-cli emits for searchability alongside
    // its stroke-font paths, paints nothing regardless of fonts.
    if svg_contains_visible_text(svg) {
        bail!(
            "SVG contains visible <text> elements; rendering them requires              fonts and is not deterministic. KiCad schematic exports draw              text as stroke-font paths."
        );
    }

    let size = tree.size();
    if size.width() <= 0.0 || size.height() <= 0.0 {
        bail!("SVG has no drawable area");
    }
    Ok(tree)
}

fn paint(
    tree: &usvg::Tree,
    transform: tiny_skia::Transform,
    width_px: u32,
    height_px: u32,
    ground: tiny_skia::Color,
) -> Result<Rendered> {
    let mut pixmap =
        tiny_skia::Pixmap::new(width_px, height_px).context("could not allocate pixmap")?;
    pixmap.fill(ground);
    resvg::render(tree, transform, &mut pixmap.as_mut());

    let png = pixmap.encode_png().context("PNG encoding failed")?;
    Ok(Rendered {
        png,
        width_px,
        height_px,
        region: None,
        board: None,
    })
}

/// The result of comparing two renders.
#[derive(Debug)]
pub struct PixelDiff {
    pub changed_pixels: u64,
    pub total_pixels: u64,
    /// Pixels that are non-white in either image: the drawing, as opposed to
    /// the paper. Drift thresholds compare against this — a schematic sheet
    /// is mostly blank page, and a percentage of the page under-reports
    /// design change by an order of magnitude.
    pub content_pixels: u64,
    /// Percentage of the page in [0, 100], rounded to 3 decimals.
    pub changed_pct: f64,
    /// Percentage of the CONTENT in [0, 100], rounded to 3 decimals; 0 when
    /// both images are blank.
    pub changed_pct_of_content: f64,
    /// Bounding box of all changed pixels (x_min, y_min, x_max, y_max),
    /// None when nothing changed.
    pub changed_bbox: Option<(u32, u32, u32, u32)>,
}

/// Per-channel-max luminance threshold under which a pixel difference is
/// noise, ported from the reference implementation (8/255).
pub const DIFF_THRESHOLD: u8 = 8;

/// Error context identifying which of the two comparison images failed to decode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PngDecodeSource {
    Before,
    After,
}

impl std::fmt::Display for PngDecodeSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Before => "before image did not decode",
            Self::After => "after image did not decode",
        })
    }
}

/// Compare two PNGs pixel-for-pixel on a shared canvas sized to the larger
/// of each dimension (missing area counts as changed).
/// Decode errors have downcastable [`PngDecodeSource`] context.
pub fn diff_pngs(before: &[u8], after: &[u8]) -> Result<PixelDiff> {
    let a = image::load_from_memory(before)
        .context(PngDecodeSource::Before)?
        .to_rgba8();
    let b = image::load_from_memory(after)
        .context(PngDecodeSource::After)?
        .to_rgba8();

    let width = a.width().max(b.width());
    let height = a.height().max(b.height());

    // The paper is whatever color dominates — kicad-cli paints its own
    // background rect, so "white" is not a safe assumption. Content is any
    // pixel that differs from the dominant color in either image.
    let background = dominant_color(&a);
    let mut changed: u64 = 0;
    let mut content: u64 = 0;
    let mut bbox: Option<(u32, u32, u32, u32)> = None;

    for y in 0..height {
        for x in 0..width {
            let pa = pixel_or_white(&a, x, y);
            let pb = pixel_or_white(&b, x, y);
            if pa != background || pb != background {
                content += 1;
            }
            let delta = pa
                .iter()
                .zip(pb.iter())
                .map(|(ca, cb)| ca.abs_diff(*cb))
                .max()
                .unwrap_or(0);
            if delta > DIFF_THRESHOLD {
                changed += 1;
                bbox = Some(match bbox {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                });
            }
        }
    }

    let total = u64::from(width) * u64::from(height);
    let round3 = |v: f64| (v * 1000.0).round() / 1000.0;
    let pct = if total == 0 {
        0.0
    } else {
        round3(changed as f64 / total as f64 * 100.0)
    };
    let pct_of_content = if content == 0 {
        0.0
    } else {
        round3(changed as f64 / content as f64 * 100.0)
    };
    Ok(PixelDiff {
        changed_pixels: changed,
        total_pixels: total,
        content_pixels: content,
        changed_pct: pct,
        changed_pct_of_content: pct_of_content,
        changed_bbox: bbox,
    })
}

/// The most frequent flattened color in an image: the paper. A render is
/// mostly background by construction, so the mode is unambiguous.
fn dominant_color(img: &image::RgbaImage) -> [u8; 3] {
    let mut counts: std::collections::HashMap<[u8; 3], u64> = std::collections::HashMap::new();
    for y in 0..img.height() {
        for x in 0..img.width() {
            *counts.entry(pixel_or_white(img, x, y)).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .map(|(c, _)| c)
        .unwrap_or([255, 255, 255])
}

/// Flatten onto white outside an image's bounds and under transparency, so
/// alpha deltas register as color deltas instead of disappearing.
fn pixel_or_white(img: &image::RgbaImage, x: u32, y: u32) -> [u8; 3] {
    if x >= img.width() || y >= img.height() {
        return [255, 255, 255];
    }
    let p = img.get_pixel(x, y).0;
    let alpha = u16::from(p[3]);
    let over = |c: u8| ((u16::from(c) * alpha + 255 * (255 - alpha)) / 255) as u8;
    [over(p[0]), over(p[1]), over(p[2])]
}

/// Probe for `<text` elements whose opening tag does NOT declare full
/// transparency. kicad-cli stamps `opacity="0"` on every text element it
/// emits; anything else is treated as visible and refused.
fn svg_contains_visible_text(svg: &[u8]) -> bool {
    let text = String::from_utf8_lossy(svg);
    let mut rest = text.as_ref();
    while let Some(i) = rest.find("<text") {
        let tag_body = &rest[i..];
        let end = tag_body.find('>').unwrap_or(tag_body.len());
        if !tag_body[..end].contains("opacity=\"0\"") {
            return true;
        }
        rest = &tag_body[end..];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect x="10" y="10" width="30" height="20" fill="#112233"/></svg>"##;

    #[test]
    fn renders_a_rect_at_requested_width() {
        let out = svg_to_png(RECT_SVG, 200).unwrap();
        assert_eq!(out.width_px, 200);
        assert_eq!(out.height_px, 100, "aspect ratio preserved");
        let img = image::load_from_memory(&out.png).unwrap().to_rgba8();
        assert_eq!(
            img.get_pixel(50, 40).0,
            [0x11, 0x22, 0x33, 255],
            "rect body"
        );
        assert_eq!(img.get_pixel(5, 5).0, [255, 255, 255, 255], "white ground");
    }

    #[test]
    fn a_drawing_wider_than_its_page_is_rendered_whole() {
        let svg =
            include_bytes!("../../copperpour-core/tests/fixtures/board_diff_kicad11/diff.svg");
        let out = svg_drawing_to_png(svg, 8000).unwrap();
        assert_eq!(out.width_px, 8000);
        let img = image::load_from_memory(&out.png).unwrap().to_rgba8();
        // The added track lies past the right edge of KiCad's A3 page.
        let green = img
            .enumerate_pixels()
            .find(|(_, _, pixel)| pixel.0 == [0x33, 0xA5, 0x33, 255]);
        assert!(green.is_some_and(|(x, _, _)| x > 7000), "{green:?}");
    }

    #[test]
    fn same_input_renders_byte_identically_twice() {
        // Smoke test only — the real determinism gate is the cross-OS CI
        // hash comparison added with the visual tools.
        let a = svg_to_png(RECT_SVG, 200).unwrap();
        let b = svg_to_png(RECT_SVG, 200).unwrap();
        assert_eq!(a.png, b.png);
    }

    #[test]
    fn visible_text_is_refused_not_silently_dropped() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><text x="0" y="8">hi</text></svg>"##;
        let err = svg_to_png(svg, 100).unwrap_err().to_string();
        assert!(err.contains("visible <text>"), "{err}");
    }

    /// kicad-cli pairs every visible string with an invisible text element
    /// (opacity 0) for searchability; those must render, not refuse.
    #[test]
    fn kicads_invisible_searchability_text_is_allowed() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><text x="0" y="8" opacity="0" stroke-opacity="0">R1</text><rect x="2" y="2" width="10" height="5" fill="#000000"/></svg>"##;
        let out = svg_to_png(svg, 100).unwrap();
        assert_eq!(out.width_px, 100);
    }

    #[test]
    fn diff_reports_the_changed_region() {
        let before = svg_to_png(RECT_SVG, 100).unwrap();
        let moved: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect x="60" y="10" width="30" height="20" fill="#112233"/></svg>"##;
        let after = svg_to_png(moved, 100).unwrap();
        let diff = diff_pngs(&before.png, &after.png).unwrap();
        assert!(diff.changed_pixels > 0);
        let (x0, _, x1, _) = diff.changed_bbox.unwrap();
        assert!(
            x0 >= 10 && x1 <= 90,
            "change confined to the two rect sites"
        );
    }

    #[test]
    fn identical_images_diff_to_zero_with_no_bbox() {
        let a = svg_to_png(RECT_SVG, 100).unwrap();
        let diff = diff_pngs(&a.png, &a.png).unwrap();
        assert_eq!(diff.changed_pixels, 0);
        assert_eq!(diff.changed_pct, 0.0);
        assert!(diff.changed_bbox.is_none());
    }

    #[test]
    fn a_bad_current_image_is_distinct_from_a_bad_baseline() {
        let baseline = svg_to_png(RECT_SVG, 100).unwrap();
        let failure = diff_pngs(&baseline.png, b"not an image").unwrap_err();
        assert_eq!(failure.downcast_ref(), Some(&PngDecodeSource::After));
    }
}
