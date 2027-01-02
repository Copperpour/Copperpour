//! The extent of the text a schematic sheet draws for its labels and for its
//! placed symbols' fields, placed as eeschema 10 places it (#111).
//!
//! A string's extent is the ink of its strokes, with half the stroke width
//! each side. `FONT::getLinePositions` (`common/font/font.cpp`) puts its first
//! glyph for the justification and its baseline for the vertical one. Along
//! the string, each glyph's strokes run as far from its start as its entry in
//! `common/newstroke_font.cpp` says, and an overbar from a tenth of the width
//! past its first glyph to a tenth short of its last's end
//! (`FONT::drawMarkup`). Across it, capitals and digits reach from 20/21 of the
//! height above the baseline to 1/21 below it (`STROKE_FONT_SCALE`,
//! `FONT_OFFSET`), other glyphs as far as their entries say. An overbar is
//! 1.23 heights up (`METRICS::m_OverbarHeight`); sub- and superscripts are 0.8
//! high, 0.12 down or 0.28 up (`STROKE_FONT::GetTextAsGlyphs`).
//!
//! Where each string sits follows eeschema:
//! - a field: centred on the centre of the box `SCH_FIELD::GetBoundingBox`
//!   lays out (`eeschema/sch_field.cpp`), at the field's written `(at …)`,
//!   justified and turned by its own angle and then turned and mirrored with
//!   its symbol, and drawn upright there (`SCH_FIELD::Plot`, `GetDrawRotation`);
//! - a net label: from its anchor, raised off its wire by
//!   `SCH_LABEL_BASE::GetSchematicTextOffset`, justified as written;
//! - a global label: inside the outline `SCH_GLOBALLABEL::CreateGraphicShape`
//!   draws (plus any overbar protruding past it);
//! - a hierarchical label: beside the flag `SCH_HIERLABEL::CreateGraphicShape`
//!   draws, the two together its extent.
//!
//! Each glyph advances as far as its entry says (`STROKE_FONT::loadNewStrokeFont`);
//! the whole travel justifies the string, and a text box, which sizes a
//! field's box and a global label's outline, ends 0.2 of the last glyph's size
//! short of it (`STROKE_FONT::GetTextAsGlyphs`). Outside ASCII the degree,
//! plus-minus, micro and ohm signs are their entries'; any other glyph is taken
//! as `X`. A string is counted as drawn: escapes
//! such as `{slash}` read as `UnescapeString` reads them, and markup braces
//! (`~{}`, `_{}`, `^{}`) left out. The default-plot helpers use eeschema's
//! default ratios, line width and overbar offset ratio; the `*_with_pen` and
//! `*_with_plot` variants accept project settings ([`TextPlot`]). Italic,
//! outline fonts, unit names other than letters and text variables are taken
//! as written for labels and fields. Sheet fields, sheet pins, labels' own
//! fields and private fields are not measured by [`text_extents`].
//! [`free_note_bounds`] covers plain sheet notes separately.

use crate::geometry::{PinTransform, round6, transform_pin};
use crate::parser::SexpNode;
use crate::schematic::{LabelKind, SymbolBounds, find_lib_symbol, parse_at, symbol_instance};

/// The printable ASCII glyphs of `common/newstroke_font.cpp`, from space to
/// `~`, in 21sts of the text size: each one's advance, read off the first two
/// characters of its entry, how far its strokes reach above and below the
/// baseline, and where they start and end from the glyph's start.
#[rustfmt::skip]
const ADVANCE: [i8; 95] = [
    16, 10, 16, 21, 20, 24, 26, 10, 14, 14, 16, 26, 10, 26, 10, 22,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 10, 10, 26, 26, 26, 18,
    27, 18, 21, 21, 21, 19, 18, 21, 22, 10, 16, 21, 17, 24, 22, 22,
    21, 22, 21, 20, 16, 22, 18, 24, 20, 18, 20, 14, 14, 14, 12, 16,
    8, 19, 19, 18, 19, 18, 12, 19, 19, 10, 10, 17, 11, 28, 19, 19,
    19, 19, 13, 17, 12, 19, 16, 22, 17, 16, 17, 14, 20, 14, 15,
];
#[rustfmt::skip]
const TOP: [i8; 95] = [
    0, 20, 20, 22, 23, 20, 20, 20, 23, 23, 20, 15, 0, 7, 1, 21,
    20, 20, 20, 20, 21, 20, 20, 20, 20, 20, 12, 12, 13, 10, 13, 20,
    16, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 22, 22, 22, 21, -3,
    21, 13, 20, 13, 20, 13, 20, 13, 20, 20, 20, 20, 20, 13, 13, 13,
    13, 13, 13, 13, 20, 13, 13, 13, 13, 13, 13, 23, 22, 23, 9,
];
#[rustfmt::skip]
const FOOT: [i8; 95] = [
    0, 1, -16, 5, 4, 1, 1, -16, 9, 9, -11, 1, 4, -7, 1, 6,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 4, -1, -4, -1, 1,
    4, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 8, 5, 8, -18, 3,
    -18, 1, 1, 1, 1, 1, 1, 8, 1, 1, 8, 1, 1, 1, 1, 1,
    8, 8, 1, 1, 1, 1, 1, 1, 1, 8, 1, 9, 8, 9, -7,
];
#[rustfmt::skip]
const LEFT: [i8; 95] = [
    0, 4, 4, 2, 4, 4, 5, 4, 5, 3, 3, 5, 4, 5, 4, 2,
    4, 4, 3, 3, 4, 4, 4, 3, 4, 4, 4, 4, 5, 5, 5, 4,
    4, 2, 5, 4, 5, 5, 5, 4, 5, 5, 3, 5, 5, 5, 5, 4,
    5, 4, 5, 4, 2, 5, 2, 3, 3, 2, 3, 6, -2, 3, 2, 0,
    2, 4, 5, 4, 4, 4, 2, 4, 5, 4, 1, 5, 5, 5, 5, 4,
    5, 4, 5, 4, 2, 5, 3, 3, 3, 3, 3, 4, 10, 3, 2,
];
#[rustfmt::skip]
const RIGHT: [i8; 95] = [
    0, 6, 12, 19, 16, 20, 22, 6, 11, 9, 13, 21, 6, 21, 6, 20,
    16, 16, 16, 16, 17, 16, 16, 17, 16, 16, 6, 6, 21, 21, 21, 14,
    23, 16, 17, 17, 17, 15, 15, 17, 17, 5, 11, 17, 15, 19, 17, 18,
    17, 19, 17, 16, 14, 17, 16, 21, 17, 16, 17, 11, 16, 8, 10, 16,
    5, 14, 15, 14, 14, 14, 10, 14, 14, 6, 6, 13, 8, 23, 14, 15,
    15, 14, 11, 13, 10, 14, 13, 19, 14, 13, 14, 11, 10, 10, 12,
];

/// A glyph's advance, top, foot, left and right in 21sts. Outside ASCII the
/// degree, plus-minus, micro and ohm signs are their entries'; any other is
/// taken as `X`.
fn glyph(c: char) -> (i8, i8, i8, i8, i8) {
    match c {
        '\u{b0}' => (16, 20, -14, 5, 11),
        '\u{b1}' => (26, 19, 1, 5, 21),
        '\u{b5}' | '\u{3bc}' => (22, 13, 8, 5, 18),
        '\u{3a9}' | '\u{2126}' => (24, 20, 1, 4, 20),
        _ => {
            let i = (c as usize)
                .checked_sub(0x20)
                .filter(|i| *i < ADVANCE.len())
                .unwrap_or('X' as usize - 0x20);
            (ADVANCE[i], TOP[i], FOOT[i], LEFT[i], RIGHT[i])
        }
    }
}

/// The project's text and label spacing, as ratios of the text height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelRatios {
    /// `drawing.text_offset_ratio`: from a wire to a local label's text, and
    /// from a hierarchical label's flag to its text.
    pub text_offset: f64,
    /// `drawing.label_size_ratio`: from a global label's text to its outline.
    pub label_size: f64,
}

impl Default for LabelRatios {
    /// `DEFAULT_TEXT_OFFSET_RATIO` and `DEFAULT_LABEL_SIZE_RATIO`
    /// (`eeschema/default_values.h`).
    fn default() -> Self {
        Self {
            text_offset: 0.15,
            label_size: 0.375,
        }
    }
}

/// `DEFAULT_LINE_WIDTH_MILS`, 6 mils, the pen text without a thickness of its
/// own is drawn with (`SCH_FIELD::Plot`, `GetEffectiveTextPenWidth`).
const DEFAULT_LINE_WIDTH_MM: f64 = 0.1524;

/// `JOB_EXPORT_SCH_PLOT`'s default minimum pen: a hairline at 300 dpi.
const DEFAULT_PLOT_MIN_PEN_MM: f64 = 0.0847;

/// KiCad's default `schematic.drawing.overbar_offset_ratio`
/// (`METRICS::m_OverbarHeight`).
const DEFAULT_OVERBAR_OFFSET_RATIO: f64 = 1.23;

/// Project-level text plotting metrics from `schematic.drawing`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextPlot {
    /// `default_line_thickness` in millimetres (default 6 mil = 0.1524 mm).
    pub default_pen: f64,
    /// `overbar_offset_ratio` as a multiple of text height (default 1.23).
    pub overbar_ratio: f64,
}

impl Default for TextPlot {
    fn default() -> Self {
        Self {
            default_pen: DEFAULT_LINE_WIDTH_MM,
            overbar_ratio: DEFAULT_OVERBAR_OFFSET_RATIO,
        }
    }
}

const SCHEMATIC_IU_PER_MM: f64 = 10_000.0;
// KiCad's parseInternalUnits uses 7071/10000, not the exact 1/sqrt(2).
const MAX_SCHEMATIC_COORD_MM: f64 = i32::MAX as f64 * (7071.0 / 10_000.0) / SCHEMATIC_IU_PER_MM;

/// Whose text an extent holds.
#[derive(Debug, Clone, PartialEq)]
pub enum TextOwner {
    Label {
        kind: LabelKind,
        net: String,
        uuid: Option<String>,
        /// The label's anchor, its `(at …)`.
        at: (f64, f64),
        /// Whether the lettering runs vertically on the sheet.
        is_vertical: bool,
    },
    Field {
        reference: String,
        unit: u32,
        /// The placed symbol's `uuid`, which tells two unannotated `R?` apart.
        symbol_uuid: Option<String>,
        field: String,
        /// The embedded symbol definition declares `(power)`.
        is_power_symbol: bool,
    },
}

/// One drawn string and what it covers.
#[derive(Debug, Clone)]
pub struct TextExtent {
    pub owner: TextOwner,
    /// The string as drawn: unescaped, a multi-unit Reference with its unit
    /// letter, a field showing its name as `Name: value`, markup as written.
    pub text: String,
    /// The string alone.
    pub run: SymbolBounds,
    /// What the sheet shows of the item: the run, and a label's outline or flag.
    pub bounds: SymbolBounds,
    /// What is compared: the run, and a label's outline or flag at its drawn
    /// line, as a symbol's body is, so that outlines which only meet, such as
    /// global labels stacked on the grid, do not overlap.
    pub compared: SymbolBounds,
}

impl TextExtent {
    /// The text-only bounds at KiCad's reported coordinate precision.
    pub fn reported_run(&self) -> SymbolBounds {
        rounded(self.run)
    }

    /// Wire crossings use the run alone. A local label sits beside its wire:
    /// its descenders' box can spill across the baseline, but a wire along
    /// that line or meeting it from the far side is not a crossing.
    pub fn wire_crossing_bounds(&self) -> SymbolBounds {
        let mut bounds = self.run;
        if let TextOwner::Label {
            kind: LabelKind::NetLabel,
            at: (x, y),
            is_vertical,
            ..
        } = self.owner
        {
            if is_vertical {
                bounds.max_x = bounds.max_x.min(x);
            } else {
                bounds.max_y = bounds.max_y.min(y);
            }
        }
        bounds
    }

    fn new(
        owner: TextOwner,
        text: String,
        run: SymbolBounds,
        bounds: SymbolBounds,
        compared: SymbolBounds,
    ) -> Self {
        Self {
            owner,
            text,
            run,
            bounds: rounded(bounds),
            compared,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Justify {
    Start,
    Center,
    End,
}

/// The text attributes an extent needs, read as `parseEDA_TEXT` reads them:
/// no `justify` means centred on both axes.
#[derive(Debug, Clone, Copy)]
struct TextStyle {
    height: f64,
    width: f64,
    /// `EDA_TEXT::GetEffectiveTextPenWidth()`: a thickness of its own, else a
    /// fifth of the width when bold or an eighth, which text boxes, labels'
    /// offsets and outlines use.
    pen: f64,
    /// The pen the text is drawn with: the thickness, else a fifth of the
    /// width when bold, else the default line width.
    stroke: f64,
    horizontal: Justify,
    vertical: Justify,
}

impl TextStyle {
    fn of(node: &SexpNode) -> Self {
        Self::with_pen(node, DEFAULT_LINE_WIDTH_MM, false)
    }

    fn with_pen(node: &SexpNode, default_pen: f64, floor_before_clamp: bool) -> Self {
        Self::with_explicit_thickness(node, default_pen, |t| *t > 0.0, floor_before_clamp)
    }

    fn with_explicit_thickness(
        node: &SexpNode,
        default_pen: f64,
        is_explicit: impl FnOnce(&f64) -> bool,
        floor_before_clamp: bool,
    ) -> Self {
        let effects = node.find("effects");
        let font = effects.and_then(|e| e.find("font"));
        let size = font.and_then(|f| f.find("size"));
        let height = size.and_then(|s| s.get_f64(1)).unwrap_or(1.27).abs();
        let width = size.and_then(|s| s.get_f64(2)).unwrap_or(height).abs();
        let bold = font.is_some_and(|f| flag(f, "bold"));
        let thickness = font
            .and_then(|f| f.find_f64("thickness"))
            .filter(is_explicit);
        // `ClampTextPenSize`: no more than a quarter of the smaller size.
        let clamp = |pen: f64| pen.min(width.min(height) * 0.25);
        let (pen, raw_stroke) = match thickness {
            Some(t) => (t, t),
            None if bold => (width / 5.0, width / 5.0),
            None => (width / 8.0, default_pen),
        };
        // Fields (SCH_FIELD::Plot) floor to the minimum pen before clamping to
        // size / 4, so tiny fields plot at size / 4; labels, notes, text boxes,
        // library graphic text and directive flags clamp first and floor after.
        let stroke = if floor_before_clamp {
            clamp(raw_stroke.max(DEFAULT_PLOT_MIN_PEN_MM))
        } else {
            clamp(raw_stroke).max(DEFAULT_PLOT_MIN_PEN_MM)
        };
        let justify = effects.and_then(|e| e.find("justify"));
        let token = |t: &str| {
            justify.is_some_and(|j| {
                j.children()
                    .unwrap_or(&[])
                    .iter()
                    .any(|c| c.as_str() == Some(t))
            })
        };
        let horizontal = if token("left") {
            Justify::Start
        } else if token("right") {
            Justify::End
        } else {
            Justify::Center
        };
        let vertical = if token("top") {
            Justify::Start
        } else if token("bottom") {
            Justify::End
        } else {
            Justify::Center
        };
        Self {
            height,
            width,
            pen: clamp(pen),
            stroke,
            horizontal,
            vertical,
        }
    }

    /// The width `EDA_TEXT::GetTextBox` gives the text, padded by `pen`.
    fn box_width(&self, drawn: &Drawn) -> f64 {
        drawn.advance() * self.width + 3.0 * self.pen
    }

    /// The baseline below the text's position, in its own Y-down frame, as
    /// `FONT::getLinePositions` sets it for a vertical justification.
    fn baseline(&self, vertical: Justify) -> f64 {
        let (h, s) = (self.height, self.stroke);
        match vertical {
            Justify::Start => h - 0.052 * s,
            Justify::Center => 0.415 * h - 0.052 * s,
            Justify::End => -0.17 * h - 0.052 * s,
        }
    }

    /// The text's strokes drawn at the origin, unturned, in its own Y-down
    /// frame: along x from where `FONT::getLinePositions` puts the first
    /// glyph for the justification of the cursor's travel, a pen's 1/1.52 in
    /// at either end, and across it about the baseline for the vertical one.
    fn drawn(&self, drawn: &Drawn, vertical: Justify, overbar_ratio: f64) -> SymbolBounds {
        let (w, s) = (self.width, self.stroke);
        let origin = match self.horizontal {
            Justify::Start => s / 1.52,
            Justify::Center => -drawn.travel() * w / 2.0,
            Justify::End => -drawn.travel() * w - s / 1.52,
        };
        let (first, last) = drawn.ink();
        let baseline = self.baseline(vertical);
        let (top, foot) = drawn.reach(overbar_ratio);
        SymbolBounds {
            min_x: origin + first * w - s / 2.0,
            min_y: baseline - top * self.height - s / 2.0,
            max_x: origin + last * w + s / 2.0,
            max_y: baseline + foot * self.height + s / 2.0,
        }
    }
}

/// How a drawn character sits on the line.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Script {
    Line,
    Sub,
    Super,
}

impl Script {
    /// The size it draws at: 0.8 in a sub- or superscript.
    fn scale(self) -> f64 {
        if self == Script::Line { 1.0 } else { 0.8 }
    }
}

/// The characters a string draws, each with how it sits on the line and
/// whether an overbar runs over it.
struct Drawn {
    chars: Vec<(char, Script, bool)>,
}

impl Drawn {
    /// An opening `~{`, `_{` or `^{` and the `}` that closes it are markup.
    fn of(text: &str) -> Self {
        let source: Vec<char> = text.chars().collect();
        let (mut chars, mut open, mut i) = (Vec::new(), Vec::new(), 0);
        while i < source.len() {
            match source[i] {
                c @ ('~' | '_' | '^') if source.get(i + 1) == Some(&'{') => {
                    open.push(c);
                    i += 1;
                }
                '}' if !open.is_empty() => {
                    open.pop();
                }
                c => {
                    // KiCad keeps a glyph subscripted if any enclosing markup
                    // is subscript, even when a superscript is nested inside it.
                    let script = if open.contains(&'_') {
                        Script::Sub
                    } else if open.contains(&'^') {
                        Script::Super
                    } else {
                        Script::Line
                    };
                    chars.push((c, script, open.contains(&'~')));
                }
            }
            i += 1;
        }
        Self { chars }
    }

    fn overbar(&self) -> bool {
        self.chars.iter().any(|(_, _, barred)| *barred)
    }

    fn superscript(&self) -> bool {
        self.chars
            .iter()
            .any(|(_, script, _)| *script == Script::Super)
    }

    /// How far the cursor travels across the string, as a multiple of the
    /// text width: each glyph's advance at its script's size.
    fn travel(&self) -> f64 {
        self.chars
            .iter()
            .map(|(c, script, _)| f64::from(glyph(*c).0) / 21.0 * script.scale())
            .sum()
    }

    /// The string's advance: its travel less the gap after the last glyph,
    /// at that glyph's size.
    fn advance(&self) -> f64 {
        match self.chars.last() {
            Some((_, script, _)) => self.travel() - 0.2 * script.scale(),
            None => 0.0,
        }
    }

    /// Where the strokes start and end along the string, from its first
    /// glyph's start, as multiples of the text width: each glyph's from its
    /// own start, and an overbar's from a tenth past its first glyph's start
    /// to a tenth short of its last glyph's end (`FONT::drawMarkup`).
    fn ink(&self) -> (f64, f64) {
        let (mut first, mut last) = (f64::INFINITY, f64::NEG_INFINITY);
        let (mut x, mut bar) = (0.0, None);
        for item in self.chars.iter().map(Some).chain([None]) {
            let barred = item.is_some_and(|(_, _, barred)| *barred);
            match bar {
                None if barred => bar = Some(x),
                Some(start) if !barred => {
                    first = first.min(start + 0.1);
                    last = last.max(x - 0.1);
                    bar = None;
                }
                _ => {}
            }
            let Some((c, script, _)) = item else {
                break;
            };
            let scale = script.scale();
            let (advance, _, _, left, right) = glyph(*c);
            if *c != ' ' {
                first = first.min(x + f64::from(left) / 21.0 * scale);
                last = last.max(x + f64::from(right) / 21.0 * scale);
            }
            x += f64::from(advance) / 21.0 * scale;
        }
        if first > last {
            (0.0, 0.0)
        } else {
            (first, last)
        }
    }

    /// How far the strokes reach above and below the baseline, as fractions
    /// of the height.
    fn reach(&self, overbar_ratio: f64) -> (f64, f64) {
        let (mut top, mut foot) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (c, script, _) in self.chars.iter().filter(|(c, _, _)| *c != ' ') {
            let (_, t, f, _, _) = glyph(*c);
            let (t, f) = (f64::from(t) / 21.0, f64::from(f) / 21.0);
            let (t, f) = match script {
                Script::Line => (t, f),
                Script::Super => (0.28 + 0.8 * t, 0.8 * f - 0.28),
                Script::Sub => (0.8 * t - 0.12, 0.12 + 0.8 * f),
            };
            top = top.max(t);
            foot = foot.max(f);
        }
        if self.overbar() {
            top = top.max(overbar_ratio);
            foot = foot.max(-overbar_ratio);
        } else if !top.is_finite() {
            (top, foot) = (20.0 / 21.0, 1.0 / 21.0);
        }
        (top, foot)
    }
}

/// The string KiCad shows for the escaped one it writes (`UnescapeString`,
/// `common/string_utils.cpp`): a known brace escape becomes its character,
/// so `{slash}` is `/`, and the text inside other braces is decoded the same
/// way. Formatting (`~{…}`, `_{…}`, `^{…}`) and variables (`${…}`) keep their
/// braces. There is no nesting limit; a caller that needs one checks first.
pub fn unescape(text: &str) -> String {
    let source: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < source.len() {
        if source[i] != '{' {
            out.push(source[i]);
            i += 1;
            continue;
        }
        let prev = i.checked_sub(1).map(|p| source[p]);
        let (mut depth, mut j) = (1, i + 1);
        while j < source.len() {
            match source[j] {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            j += 1;
        }
        let token: String = source[i + 1..j.min(source.len())].iter().collect();
        if j >= source.len() {
            out.push('{');
            out.push_str(&unescape(&token));
        } else if matches!(prev, Some('$' | '~' | '^' | '_')) {
            out.push('{');
            out.push_str(&unescape(&token));
            out.push('}');
        } else {
            match token.as_str() {
                "dblquote" => out.push('"'),
                "quote" => out.push('\''),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "backslash" => out.push('\\'),
                "slash" => out.push('/'),
                "bar" => out.push('|'),
                "comma" => out.push(','),
                "colon" => out.push(':'),
                "space" => out.push(' '),
                "dollar" => out.push('$'),
                "tab" => out.push('\t'),
                "return" => out.push('\n'),
                "brace" => out.push('{'),
                _ => {
                    out.push('{');
                    out.push_str(&unescape(&token));
                    out.push('}');
                }
            }
        }
        i = j + 1;
    }
    out
}

/// A `(bold yes)`-style flag, or the bare atom older files write.
pub fn flag(node: &SexpNode, name: &str) -> bool {
    node.children().unwrap_or(&[]).iter().any(|c| match c {
        SexpNode::Atom(a) => a == name,
        SexpNode::List(_) => {
            c.head() == Some(name) && c.get(1).and_then(|v| v.as_str()).unwrap_or("yes") == "yes"
        }
        SexpNode::Str(_) => false,
    })
}

/// Whether an angle is an odd number of quarter turns.
fn is_vertical(degrees: f64) -> bool {
    ((degrees / 90.0).round() as i64).rem_euclid(2) == 1
}

fn checked_text(text: &str, node: &SexpNode) -> Result<(), &'static str> {
    if text.contains("${") || text.contains("@{") {
        return Err("unresolved_text_variable");
    }
    if text.contains('\n') {
        return Err("unsupported_multiline_text");
    }
    if !text
        .chars()
        .all(|c| matches!(c, ' '..='~' | '°' | '±' | 'µ' | 'μ' | 'Ω' | 'Ω'))
    {
        return Err("unsupported_glyph");
    }
    let effects = node.find("effects");
    if effects.and_then(|e| e.find("font")).is_some_and(|f| {
        f.find("face").is_some() || flag(f, "italic") || f.find("line_spacing").is_some()
    }) || effects
        .and_then(|e| e.find("justify"))
        .is_some_and(|j| flag(j, "mirror"))
    {
        return Err("unsupported_text_style");
    }
    Ok(())
}

/// Check the limits of the stroke-font reader before using its estimate for
/// a verdict. The overlap tool can still use its existing approximate boxes.
pub fn check_text_extent(node: &SexpNode, extent: &TextExtent) -> Result<(), &'static str> {
    checked_text(&extent.text, node)
}

/// Ink bounds in mm of a graphic `(text …)` item inside a library symbol,
/// placed through `transform`.
///
/// KiCad stores library-symbol graphic text rotation in tenths of a degree
/// (e.g. `900` for 90°). Returns `Ok(None)` when the text is private, hidden,
/// or whitespace-only, and `Err(reason)` when the text uses an unmeasured
/// style, non-quarter-turn angle, multiline text, markup, or variable.
pub fn library_text_bounds(
    node: &SexpNode,
    transform: PinTransform,
) -> Result<Option<SymbolBounds>, &'static str> {
    library_text_bounds_with_pen(node, transform, DEFAULT_LINE_WIDTH_MM)
}

/// Like [`library_text_bounds`], using `default_pen` when the text sets no
/// explicit thickness and is not bold.
pub fn library_text_bounds_with_pen(
    node: &SexpNode,
    transform: PinTransform,
    default_pen: f64,
) -> Result<Option<SymbolBounds>, &'static str> {
    if node.head() != Some("text") {
        return Err("library_symbol_graphic_text_not_measured");
    }
    if matches!(node.get(1), Some(SexpNode::Atom(a)) if a == "private")
        || flag(node, "hide")
        || node.find("effects").is_some_and(|e| flag(e, "hide"))
    {
        return Ok(None);
    }
    let raw = match node.get(1) {
        Some(SexpNode::Str(text)) => text,
        _ => return Err("library_symbol_graphic_text_not_measured"),
    };
    let text = unescape(raw);
    if text.trim().is_empty() {
        return Ok(None);
    }
    checked_text(&text, node)?;
    if ["~{", "^{", "_{"]
        .iter()
        .any(|markup| text.contains(markup))
    {
        return Err("unsupported_markup");
    }
    let (x, y, raw_angle) = parse_at(node).ok_or("invalid_text_geometry")?;
    if ![x, y, raw_angle].into_iter().all(f64::is_finite) {
        return Err("invalid_text_geometry");
    }
    // KiCad library symbol graphic text stores rotation in tenths of a degree
    // and treats any non-zero quarter-turn (900, 1800, 2700) as vertical (90°).
    if (raw_angle / 900.0).fract().abs() > 1e-9 {
        return Err("library_symbol_graphic_text_not_measured");
    }
    let lib_angle = if raw_angle.rem_euclid(3600.0) == 0.0 {
        0.0
    } else {
        90.0
    };
    let style = TextStyle::with_pen(node, default_pen, false);
    let drawn = Drawn::of(&text);
    let anchor = transform_pin(x, y, transform);
    let drawn_vertical = (lib_angle == 90.0) != is_vertical(transform.rotation_deg);
    let flip = |j: Justify| match j {
        Justify::Start => Justify::End,
        Justify::Center => Justify::Center,
        Justify::End => Justify::Start,
    };
    // Horizontal justify follows the transformed baseline direction, keeping text upright.
    let baseline_dir = placed(turn((1.0, 0.0), lib_angle), transform);
    let flip_h = if drawn_vertical {
        baseline_dir.1 > 0.0
    } else {
        baseline_dir.0 < 0.0
    };
    let eff_h = if flip_h {
        flip(style.horizontal)
    } else {
        style.horizontal
    };
    // Vertical justify stays upright under pure rotations (det > 0) and mirrors
    // under reflections (det < 0) per KiCad's LIB_TEXT::Plot transform rules.
    let (a11, a21) = placed((1.0, 0.0), transform);
    let (a12, a22) = placed((0.0, 1.0), transform);
    let det = a11 * a22 - a12 * a21;
    let flip_v = det < 0.0
        && if drawn_vertical {
            a11 < -0.5
        } else {
            a12.abs() > 0.5 || a22 < -0.5
        };
    let eff_v = if flip_v {
        flip(style.vertical)
    } else {
        style.vertical
    };
    let oriented = TextStyle {
        horizontal: eff_h,
        vertical: eff_v,
        ..style
    };
    let mut bounds = oriented.drawn(&drawn, eff_v, DEFAULT_OVERBAR_OFFSET_RATIO);
    if drawn_vertical {
        bounds = turned(bounds, 90.0);
    }
    Ok(Some(moved(bounds, anchor.0, anchor.1, 0.0)))
}

// Across all 45 KiCad 10.0.9 locales, the translated `File: ` prefix on a
// hierarchical sheet's `Sheetfile` field spans:
// - travel from 1.18 em (`ko`, `파일: `) to 8.04 em (`ta`, `கோப்பு: `) /
//   7.37 em (`fi`, `Tiedosto: `);
// - left stroke bearing from 2/21 (`el`, `fi`, `zh_CN`) to 5/21 (`en`, `de`,
//   `ro`, `ta`);
// - vertical reach up to 23/21 above baseline (`zh_CN`, `zh_TW`) and 10/21
//   below (`ro`, `Fișier:`).
//
// The envelope below leaves headroom on every side.
const MAX_SHEET_FILE_PREFIX_TRAVEL: f64 = 12.0;
const MIN_SHEET_FILE_PREFIX_LEFT: f64 = 0.0;
const MAX_SHEET_FILE_PREFIX_LEFT: f64 = 5.0 / 21.0;
const MAX_SHEET_FILE_PREFIX_TOP: f64 = 24.0 / 21.0;
const MAX_SHEET_FILE_PREFIX_FOOT: f64 = 12.0 / 21.0;

/// Bounds for a hierarchical sheet's `Sheetfile` (or KiCad 6 `Sheet file`)
/// field.
///
/// When `(show_name yes)` is set, KiCad renders `Sheetfile: <value>` in every
/// language, so `exact` is `true` and `guaranteed == Some(possible)`.
/// Otherwise KiCad translates the `File: ` prefix into its UI language, so
/// `guaranteed` covers only the ink assured regardless of translation (or
/// `None` when the value has no ink) and `possible` covers the bounded prefix
/// envelope.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SheetFileFieldBounds {
    pub exact: bool,
    pub guaranteed: Option<SymbolBounds>,
    pub possible: SymbolBounds,
}

fn parse_saved_field(node: &SexpNode) -> Result<Option<(&str, &str)>, &'static str> {
    if matches!(node.get(1), Some(SexpNode::Atom(a)) if a == "private")
        || flag(node, "hide")
        || node.find("effects").is_some_and(|e| flag(e, "hide"))
    {
        return Ok(None);
    }
    let name = node
        .get(1)
        .and_then(SexpNode::as_str)
        .ok_or("invalid_field")?;
    let value = node
        .get(2)
        .and_then(SexpNode::as_str)
        .ok_or("invalid_field")?;
    Ok(Some((name, value)))
}

fn parse_field_placement(node: &SexpNode) -> Result<(f64, f64, f64), &'static str> {
    let (x, y, a) = parse_at(node).ok_or("invalid_field_position")?;
    if ![x, y, a].into_iter().all(f64::is_finite) {
        return Err("invalid_field_position");
    }
    Ok((x, y, a))
}

/// Plot a non-symbol field at its saved position. The offset is used for
/// global labels, whose fields follow the same offset as their main text.
pub fn saved_field_bounds(
    node: &SexpNode,
    offset: (f64, f64),
) -> Result<Option<SymbolBounds>, &'static str> {
    saved_field_bounds_with_plot(node, offset, TextPlot::default())
}

/// Like [`saved_field_bounds`], applying the project's text pen and overbar
/// offset ratio from `plot`.
pub fn saved_field_bounds_with_plot(
    node: &SexpNode,
    offset: (f64, f64),
    plot: TextPlot,
) -> Result<Option<SymbolBounds>, &'static str> {
    let Some((name, value)) = parse_saved_field(node)? else {
        return Ok(None);
    };
    let text = if flag(node, "show_name") {
        format!("{name}: {}", unescape(value))
    } else {
        unescape(value)
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    checked_text(&text, node)?;
    let (x, y, a) = parse_field_placement(node)?;
    let style = TextStyle::with_pen(node, plot.default_pen, true);
    let bounds = style.drawn(&Drawn::of(&text), style.vertical, plot.overbar_ratio);
    Ok(Some(moved(
        turned(bounds, if is_vertical(a) { 90.0 } else { 0.0 }),
        x + offset.0,
        y + offset.1,
        0.0,
    )))
}

/// Measure a hierarchical sheet's `Sheetfile` (or KiCad 6 `Sheet file`) field
/// without assuming KiCad's UI language when `(show_name no)` is set, applying
/// the project's text pen and overbar offset ratio from `plot`.
pub fn sheet_file_field_bounds(
    node: &SexpNode,
    plot: TextPlot,
) -> Result<Option<SheetFileFieldBounds>, &'static str> {
    let Some((name, value)) = parse_saved_field(node)? else {
        return Ok(None);
    };
    if flag(node, "show_name") {
        // KiCad 10 normalizes legacy `"Sheet file"` to `"Sheetfile"` in every language.
        let shown_name = if name == "Sheet file" {
            "Sheetfile"
        } else {
            name
        };
        let text = format!("{shown_name}: {}", unescape(value));
        checked_text(&text, node)?;
        let (x, y, a) = parse_field_placement(node)?;
        let style = TextStyle::with_pen(node, plot.default_pen, true);
        let bounds = moved(
            turned(
                style.drawn(&Drawn::of(&text), style.vertical, plot.overbar_ratio),
                if is_vertical(a) { 90.0 } else { 0.0 },
            ),
            x,
            y,
            0.0,
        );
        return Ok(Some(SheetFileFieldBounds {
            exact: true,
            guaranteed: Some(bounds),
            possible: bounds,
        }));
    }

    let value_text = unescape(value);
    checked_text(&value_text, node)?;
    let (x, y, a) = parse_field_placement(node)?;
    let style = TextStyle::with_pen(node, plot.default_pen, true);
    let drawn = Drawn::of(&value_text);
    let has_value_ink = drawn.chars.iter().any(|(c, _, _)| *c != ' ') || drawn.overbar();
    let (w, h, s) = (style.width, style.height, style.stroke);
    let baseline = style.baseline(style.vertical);
    let v_travel = drawn.travel();
    let (v_first, v_last) = drawn.ink();
    let (v_top, v_foot) = if has_value_ink {
        drawn.reach(plot.overbar_ratio)
    } else {
        (0.0, 0.0)
    };

    let (possible_min_x, possible_max_x, guaranteed_x) = match style.horizontal {
        Justify::Start => {
            let origin = s / 1.52;
            let min_left = if has_value_ink {
                v_first.min(MIN_SHEET_FILE_PREFIX_LEFT)
            } else {
                MIN_SHEET_FILE_PREFIX_LEFT
            };
            let max_right = MAX_SHEET_FILE_PREFIX_TRAVEL + if has_value_ink { v_last } else { 0.0 };
            let guaranteed = has_value_ink.then_some((
                origin + v_first.max(MAX_SHEET_FILE_PREFIX_LEFT) * w - s / 2.0,
                origin + v_last * w + s / 2.0,
            ));
            (
                origin + min_left * w - s / 2.0,
                origin + max_right * w + s / 2.0,
                guaranteed.filter(|(min_x, max_x)| min_x <= max_x),
            )
        }
        Justify::End => {
            let origin_off = -s / 1.52;
            let mut min_left =
                -(MAX_SHEET_FILE_PREFIX_TRAVEL + v_travel) + MIN_SHEET_FILE_PREFIX_LEFT;
            let max_right = -v_travel + if has_value_ink { v_last.max(0.0) } else { 0.0 };
            if has_value_ink {
                min_left = min_left.min(-v_travel + v_first);
            }
            let guaranteed = has_value_ink.then_some((
                origin_off + (-v_travel + v_first) * w - s / 2.0,
                origin_off + (-v_travel + v_last) * w + s / 2.0,
            ));
            (
                origin_off + min_left * w - s / 2.0,
                origin_off + max_right * w + s / 2.0,
                guaranteed,
            )
        }
        Justify::Center => {
            let mut min_left =
                -(MAX_SHEET_FILE_PREFIX_TRAVEL + v_travel) / 2.0 + MIN_SHEET_FILE_PREFIX_LEFT;
            let max_right = (MAX_SHEET_FILE_PREFIX_TRAVEL - v_travel) / 2.0
                + if has_value_ink { v_last.max(0.0) } else { 0.0 };
            if has_value_ink {
                min_left = min_left.min(-v_travel / 2.0 + v_first);
            }
            let guaranteed = has_value_ink.then_some((
                (-v_travel / 2.0 + v_first.max(MAX_SHEET_FILE_PREFIX_LEFT)) * w - s / 2.0,
                (-v_travel / 2.0 + v_last) * w + s / 2.0,
            ));
            (
                min_left * w - s / 2.0,
                max_right * w + s / 2.0,
                guaranteed.filter(|(min_x, max_x)| min_x <= max_x),
            )
        }
    };

    let rotation = if is_vertical(a) { 90.0 } else { 0.0 };
    let place = |b: SymbolBounds| moved(turned(b, rotation), x, y, 0.0);
    let possible = place(SymbolBounds {
        min_x: possible_min_x,
        min_y: baseline - v_top.max(MAX_SHEET_FILE_PREFIX_TOP) * h - s / 2.0,
        max_x: possible_max_x,
        max_y: baseline + v_foot.max(MAX_SHEET_FILE_PREFIX_FOOT) * h + s / 2.0,
    });
    let guaranteed = guaranteed_x.map(|(min_x, max_x)| {
        place(SymbolBounds {
            min_x,
            min_y: baseline - v_top * h - s / 2.0,
            max_x,
            max_y: baseline + v_foot * h + s / 2.0,
        })
    });
    Ok(Some(SheetFileFieldBounds {
        exact: false,
        guaranteed,
        possible,
    }))
}

/// How KiCad draws a symbol field on the sheet (`"horizontal"` or
/// `"vertical"`), matching `SCH_FIELD::GetDrawRotation`: horizontal and
/// vertical swap when the parent symbol is rotated 90° or 270°.
pub fn field_drawn_orientation(field_rotation_deg: f64, symbol_rotation_deg: f64) -> &'static str {
    if is_vertical(field_rotation_deg) != is_vertical(symbol_rotation_deg) {
        "vertical"
    } else {
        "horizontal"
    }
}

/// Turn a point about the origin by a multiple of 90°, as `RotatePoint` does
/// in Y-down space: 90° takes (x, y) to (y, −x).
fn turn((x, y): (f64, f64), degrees: f64) -> (f64, f64) {
    match (degrees / 90.0).round().rem_euclid(4.0) as u8 {
        1 => (y, -x),
        2 => (-x, -y),
        3 => (-y, x),
        _ => (x, y),
    }
}

/// Turn a box about the origin by a multiple of 90°.
fn turned(b: SymbolBounds, degrees: f64) -> SymbolBounds {
    SymbolBounds::spanning(
        turn((b.min_x, b.min_y), degrees),
        turn((b.max_x, b.max_y), degrees),
    )
}

/// Carry a point through a placed symbol's rotation and mirror about its
/// origin. `transform_pin` takes library Y-up coordinates, hence the negated y.
fn placed((x, y): (f64, f64), t: PinTransform) -> (f64, f64) {
    let at_origin = PinTransform {
        comp_x: 0.0,
        comp_y: 0.0,
        ..t
    };
    transform_pin(x, -y, at_origin)
}

/// Move a box by (dx, dy) and widen it by `grow` on every side.
fn moved(b: SymbolBounds, dx: f64, dy: f64, grow: f64) -> SymbolBounds {
    SymbolBounds {
        min_x: b.min_x + dx - grow,
        min_y: b.min_y + dy - grow,
        max_x: b.max_x + dx + grow,
        max_y: b.max_y + dy + grow,
    }
}

/// To the six decimals KiCad writes, as every reported coordinate is (#747).
fn rounded(b: SymbolBounds) -> SymbolBounds {
    SymbolBounds {
        min_x: round6(b.min_x),
        min_y: round6(b.min_y),
        max_x: round6(b.max_x),
        max_y: round6(b.max_y),
    }
}

/// eeschema's label spin styles, in the order its shape tables index them.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Spin {
    Left,
    Up,
    Right,
    Bottom,
}

impl Spin {
    fn of(vertical: bool, horizontal: Justify) -> Self {
        match (vertical, horizontal) {
            (false, Justify::End) => Spin::Left,
            (false, _) => Spin::Right,
            (true, Justify::End) => Spin::Bottom,
            (true, _) => Spin::Up,
        }
    }
}

/// The ink bounds in mm of a top-level KiCad stroke-font note. `Ok(None)`
/// means the note draws no ink; `Err` means this model cannot measure it.
pub fn free_note_bounds(node: &SexpNode) -> Result<Option<SymbolBounds>, &'static str> {
    free_note_bounds_with_pen(node, DEFAULT_LINE_WIDTH_MM)
}

/// Like [`free_note_bounds`], using `default_pen` when the note sets no
/// explicit thickness and is not bold.
pub fn free_note_bounds_with_pen(
    node: &SexpNode,
    default_pen: f64,
) -> Result<Option<SymbolBounds>, &'static str> {
    Ok(free_note_lines_with_pen(node, default_pen)?
        .into_iter()
        .reduce(joined))
}

/// The ink bounds of each line of a note, blank lines left out, measured as
/// [`free_note_bounds`] says. Empty means the note draws no ink.
pub fn free_note_lines(node: &SexpNode) -> Result<Vec<SymbolBounds>, &'static str> {
    free_note_lines_with_pen(node, DEFAULT_LINE_WIDTH_MM)
}

/// Like [`free_note_lines`], using `default_pen` when the note sets no
/// explicit thickness and is not bold.
pub fn free_note_lines_with_pen(
    node: &SexpNode,
    default_pen: f64,
) -> Result<Vec<SymbolBounds>, &'static str> {
    if node.head() != Some("text") {
        return Err("unsupported_note_type");
    }
    let text = match node.get(1) {
        Some(SexpNode::Str(text)) => text,
        _ => return Err("missing_text"),
    };
    let text = unescape(text);
    if text.trim_matches([' ', '\n']).is_empty() {
        return Ok(Vec::new());
    }
    let at = node.find("at").ok_or("invalid_position")?;
    let coord = |index| {
        at.get_f64(index)
            .filter(|v| v.is_finite())
            .ok_or("invalid_position")
    };
    let (x, y, angle) = (coord(1)?, coord(2)?, coord(3)?);
    if x.abs().max(y.abs()) > MAX_SCHEMATIC_COORD_MM {
        return Err("invalid_position");
    }
    if !matches!(angle, 0.0 | 90.0) {
        return Err("unsupported_rotation");
    }
    let effects = node.find("effects");
    let font = effects.and_then(|e| e.find("font"));
    if font.is_some_and(|f| {
        f.find("face").is_some() || f.find("line_spacing").is_some() || flag(f, "italic")
    }) || effects
        .and_then(|e| e.find("justify"))
        .is_some_and(|j| flag(j, "mirror"))
    {
        return Err("unsupported_text_style");
    }
    let size = font
        .and_then(|f| f.find("size"))
        .ok_or("invalid_font_size")?;
    // EDA_TEXT::SetTextSize clamps sizes outside this range on load.
    if !(1..=2).all(|axis| {
        size.get_f64(axis)
            .is_some_and(|v| (0.001..=250.0).contains(&v))
    }) {
        return Err("invalid_font_size");
    }
    if let Some(thickness) = font.and_then(|f| f.find("thickness"))
        && !thickness
            .get_f64(1)
            .is_some_and(|v| (0.0..=MAX_SCHEMATIC_COORD_MM).contains(&v))
    {
        return Err("invalid_text_geometry");
    }
    if text.contains("${") || text.contains("@{") {
        return Err("unresolved_text_variable");
    }
    if ["~{", "^{", "_{"]
        .iter()
        .any(|markup| text.contains(markup))
    {
        return Err("unsupported_markup");
    }
    if !text
        .chars()
        .all(|c| matches!(c, ' '..='~' | '\n' | '°' | '±' | 'µ' | 'μ' | 'Ω' | 'Ω'))
    {
        return Err("unsupported_glyph");
    }
    // GetEffectiveTextPenWidth treats a saved pen of at most 1 internal unit as automatic.
    let style = TextStyle::with_explicit_thickness(
        node,
        default_pen,
        |t| (t * SCHEMATIC_IU_PER_MM).round() > 1.0,
        false,
    );
    // GetLinePositions uses the stroke font's 1.68 pitch times its legacy
    // factor, rounded to schematic internal units (0.0001 mm). SCH_TEXT
    // then subtracts 2500 internal units along the sheet's Y axis at plot time.
    let interline = (style.height * 1.68 * 0.9583 * SCHEMATIC_IU_PER_MM).round();
    // wxStringSplit keeps interior empty lines but omits the final empty token.
    let lines = text.split_terminator('\n');
    let last_line = (lines.clone().count() - 1) as f64;
    let shift = match style.vertical {
        Justify::Start => 0.0,
        Justify::Center => (last_line * interline / 2.0).trunc(),
        Justify::End => last_line * interline,
    };
    Ok(lines
        .enumerate()
        .filter_map(|(index, line)| {
            if line.trim_matches(' ').is_empty() {
                return None;
            }
            let drawn = Drawn::of(line);
            let local = moved(
                style.drawn(&drawn, style.vertical, DEFAULT_OVERBAR_OFFSET_RATIO),
                0.0,
                (index as f64 * interline - shift) / SCHEMATIC_IU_PER_MM,
                0.0,
            );
            Some(rounded(moved(turned(local, angle), x, y - 0.25, 0.0)))
        })
        .collect())
}

/// Every label's and every visible field's extent on the sheet: the labels
/// first, placed at `ratios`, then each placed symbol's fields in file order.
pub fn text_extents(tree: &SexpNode, ratios: LabelRatios) -> Vec<TextExtent> {
    let mut extents = Vec::new();
    for (tag, kind) in [
        ("label", LabelKind::NetLabel),
        ("global_label", LabelKind::GlobalLabel),
        ("hierarchical_label", LabelKind::HierarchicalLabel),
    ] {
        extents.extend(
            tree.find_all(tag)
                .into_iter()
                .filter_map(|node| label_placement(node, kind, ratios))
                .map(|placement| placement.extent),
        );
    }
    let lib_symbols = tree
        .find("lib_symbols")
        .map(|node| node.find_all("symbol"))
        .unwrap_or_default();
    for node in tree.find_all("symbol") {
        let Some(instance) = symbol_instance(node) else {
            continue;
        };
        let lib_symbol = find_lib_symbol(&lib_symbols, &instance);
        extents.extend(
            node.find_all("property")
                .into_iter()
                .filter_map(|p| symbol_field_extent(p, &instance, lib_symbol).ok().flatten()),
        );
    }
    extents
}

/// The same field extent used by [`text_extents`], distinguishing invisible
/// fields from visible fields whose saved geometry is missing.
pub fn symbol_field_extent(
    property: &SexpNode,
    instance: &crate::schematic::SymbolInstance,
    lib_symbol: Option<&SexpNode>,
) -> Result<Option<TextExtent>, &'static str> {
    symbol_field_extent_with_plot(property, instance, lib_symbol, None, TextPlot::default())
}

/// Like [`symbol_field_extent`], formatting multi-unit `Reference` suffixes
/// with `notation` and the library symbol's `(unit_name ...)` records.
pub fn symbol_field_extent_with_notation(
    property: &SexpNode,
    instance: &crate::schematic::SymbolInstance,
    lib_symbol: Option<&SexpNode>,
    notation: UnitNotation,
) -> Result<Option<TextExtent>, &'static str> {
    symbol_field_extent_with_plot(
        property,
        instance,
        lib_symbol,
        Some(notation),
        TextPlot::default(),
    )
}

/// Like [`symbol_field_extent`], applying optional multi-unit `notation` and
/// the project's text pen and overbar offset ratio from `plot`.
pub fn symbol_field_extent_with_plot(
    property: &SexpNode,
    instance: &crate::schematic::SymbolInstance,
    lib_symbol: Option<&SexpNode>,
    notation: Option<UnitNotation>,
    plot: TextPlot,
) -> Result<Option<TextExtent>, &'static str> {
    if symbol_field_is_hidden(property) {
        return Ok(None);
    }
    let name = property
        .get(1)
        .and_then(SexpNode::as_str)
        .ok_or("invalid_field")?;
    let value = property
        .get(2)
        .and_then(SexpNode::as_str)
        .ok_or("invalid_field")?;
    let shows_name = flag(property, "show_name");
    if value.is_empty() && !shows_name {
        return Ok(None);
    }
    let at = parse_at(property).ok_or("invalid_field_position")?;
    let mut text = unescape(value);
    if name == "Reference"
        && let Some(lib) = lib_symbol.filter(|s| unit_count(s) > 1)
    {
        match notation {
            Some(notation) => text.push_str(&notation.unit_suffix(lib, instance.unit)?),
            None => text.push_str(&unit_letters(instance.unit)),
        }
    }
    if shows_name {
        text = format!("{name}: {text}");
    }
    let run = field_run(
        &TextStyle::with_pen(property, plot.default_pen, true),
        &text,
        at,
        &instance.pin_transform(),
        plot.overbar_ratio,
    );
    let owner = TextOwner::Field {
        reference: instance.reference.clone(),
        unit: instance.unit,
        symbol_uuid: instance.uuid.clone(),
        field: name.to_string(),
        is_power_symbol: lib_symbol.is_some_and(|symbol| symbol.find("power").is_some()),
    };
    Ok(Some(TextExtent::new(owner, text, run, run, run)))
}

pub fn symbol_field_is_hidden(property: &SexpNode) -> bool {
    // eeschema draws private properties only in the symbol editor.
    matches!(property.get(1), Some(SexpNode::Atom(a)) if a == "private")
        || flag(property, "hide")
        || property.find("effects").is_some_and(|e| flag(e, "hide"))
}

/// A field's run as `SCH_FIELD::Plot` draws it: centred on the centre of the
/// box `EDA_TEXT::GetTextBox` lays out about the field's position, carried
/// through the field's own angle and its symbol's rotation and mirror as
/// `SCH_FIELD::GetBoundingBox` carries it, and drawn upright there.
fn field_run(
    style: &TextStyle,
    text: &str,
    (x, y, angle): (f64, f64, f64),
    t: &PinTransform,
    overbar_ratio: f64,
) -> SymbolBounds {
    let drawn = Drawn::of(text);
    // The box: the width and its justification, and across it the height
    // KiCad gives the string, the cell and three pens, with its 0.17 stroke
    // fudge and a sixth more for an overbar. A superscript's run reaches
    // 1.08 cells up (`STROKE_FONT::GetTextAsGlyphs`).
    let cell = if drawn.superscript() { 1.08 } else { 1.0 };
    let extent_y = cell * style.height + 3.0 * style.pen;
    let overbar = if drawn.overbar() {
        extent_y / 12.0
    } else {
        0.0
    };
    let half_width = style.box_width(&drawn) / 2.0;
    let centre = (
        match style.horizontal {
            Justify::Start => half_width,
            Justify::Center => 0.0,
            Justify::End => -half_width,
        },
        match style.vertical {
            Justify::Start => 0.415 * extent_y + overbar,
            Justify::Center => 0.0,
            Justify::End => -0.415 * extent_y - overbar,
        },
    );
    let (cx, cy) = placed(turn(centre, angle), *t);
    let centred = TextStyle {
        horizontal: Justify::Center,
        ..*style
    };
    let upright = centred.drawn(&drawn, Justify::Center, overbar_ratio);
    let upright = if field_drawn_orientation(angle, t.rotation_deg) == "vertical" {
        turned(upright, 90.0)
    } else {
        upright
    };
    moved(upright, x + cx, y + cy, 0.0)
}

/// Inner and outer bounds for a placed symbol's visible field box. Unlike the
/// plotted run, a field box includes the anchor for ordinary stroke text.
/// Unbounded substitutions and font faces provide neither bound.
pub(crate) fn rule_area_field_bounds<'a>(
    field: &SexpNode,
    symbol_angle: Option<f64>,
    value_override: impl FnOnce(&str) -> Option<&'a str>,
) -> Result<Option<(Option<SymbolBounds>, SymbolBounds)>, &'static str> {
    let private = matches!(field.get(1), Some(SexpNode::Atom(name)) if name == "private");
    let effects = field.find("effects");
    let hides = |node: &SexpNode| {
        node.children()
            .unwrap_or_default()
            .iter()
            .filter(|part| {
                matches!(part, SexpNode::Atom(name) if name == "hide")
                    || part.head() == Some("hide")
            })
            .count()
    };
    if field.find_all("effects").len() > 1 || hides(field) + effects.map_or(0, hides) > 1 {
        return Err("ambiguous field visibility");
    }
    if symbol_angle.is_some() && (flag(field, "hide") || effects.is_some_and(|e| flag(e, "hide"))) {
        return Ok(None);
    }
    if field.find_all("at").len() > 1 {
        return Err("repeated field position");
    }
    let offset = usize::from(private);
    let name = field
        .get(1 + offset)
        .and_then(SexpNode::as_str)
        .ok_or("invalid field name")?;
    let raw = field
        .get(2 + offset)
        .and_then(SexpNode::as_str)
        .ok_or("invalid field value")?;
    let value = value_override(name).unwrap_or(raw);
    let (x, y, angle) = parse_at(field).ok_or("invalid field position")?;
    if !x.is_finite() || !y.is_finite() || !matches!(angle, 0.0 | 90.0 | 180.0 | 270.0) {
        return Err("invalid field position");
    }
    let font = effects.and_then(|e| e.find("font"));
    if effects.is_some_and(repeated_style_setting) {
        return Err("ambiguous field style");
    }
    let mut text = unescape(value);
    if font.is_some_and(|f| f.find("face").is_some()) || text.contains("${") || text.contains("@{")
    {
        return Err("unresolved field text extent");
    }
    let style = TextStyle::of(field);
    let localized_prefix = symbol_angle.is_none()
        && matches!(name, "Sheetfile" | "Sheet file")
        && !flag(field, "show_name");
    if flag(field, "show_name") {
        text = format!("{name}: {text}");
    }
    if !text.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
        return Err("unresolved field text extent");
    }
    let size = style.width.max(style.height);
    if !size.is_finite() || size > 250.0 {
        return Err("invalid field size");
    }
    let drawn = Drawn::of(&text);
    let suffix = if name == "Reference" {
        style.width * 2.0
    } else {
        0.0
    };
    // GetTextBox pads the stroke font by three pens and grows the vertical
    // cell by 17%. Leave a further half-cell for shape/rounding differences.
    let width = if localized_prefix {
        // The localized "File: " prefix is a single line. Don't use a
        // guessed translation length to prove separation along the text.
        f64::from(i32::MAX) * 0.0002
    } else {
        style.box_width(&drawn) + suffix + style.width / 2.0
    };
    let height = 2.0 * style.height + 4.0 * style.pen;
    let justified = |span, justify| match justify {
        Justify::Center => span / 2.0,
        _ => span,
    };
    let (dx, dy) = (
        justified(width, style.horizontal),
        justified(height, style.vertical),
    );
    let (dx, dy) = if field_drawn_orientation(angle, symbol_angle.unwrap_or(0.0)) == "vertical" {
        (dy, dx)
    } else {
        (dx, dy)
    };
    let anchor = SymbolBounds::spanning((x, y), (x, y));
    let outer = SymbolBounds::spanning((x - dx, y - dy), (x + dx, y + dy));
    // The anchor lies on or in the native box for non-italic default text.
    // A point can still enlarge a body rectangle and prove a collision.
    let inner = (!localized_prefix
        && !font.is_some_and(|f| flag(f, "italic"))
        && !text.is_empty()
        && !text.contains("~{"))
    .then_some(anchor);
    Ok(Some((inner, outer)))
}

// Font, effects and stroke trees contain settings, not repeated drawing
// children. Do not certify geometry from an earlier occurrence of a setter.
pub(crate) fn repeated_style_setting(node: &SexpNode) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    node.children()
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter(|child| child.children().is_some())
        .any(|child| !seen.insert(child.head()) || repeated_style_setting(child))
}

/// A label's extent at KiCad's default ratios.
pub fn label_extent(node: &SexpNode, kind: LabelKind) -> Option<TextExtent> {
    label_placement(node, kind, LabelRatios::default()).map(|placement| placement.extent)
}

/// Bounds of the parts that plot separately, and the offset applied to fields.
pub struct LabelPlacement {
    pub extent: TextExtent,
    pub field_offset: (f64, f64),
    pub outline: Option<SymbolBounds>,
}

pub fn label_placement(
    node: &SexpNode,
    kind: LabelKind,
    ratios: LabelRatios,
) -> Option<LabelPlacement> {
    label_placement_with_plot(node, kind, ratios, TextPlot::default())
}

/// Like [`label_placement`], applying the project's text pen and overbar
/// offset ratio from `plot`.
pub fn label_placement_with_plot(
    node: &SexpNode,
    kind: LabelKind,
    ratios: LabelRatios,
    plot: TextPlot,
) -> Option<LabelPlacement> {
    let net = node.get(1)?.as_str()?.to_string();
    let (x, y, angle) = parse_at(node)?;
    let text = unescape(&net);
    let drawn = Drawn::of(&text);
    let style = TextStyle::with_pen(node, plot.default_pen, false);
    // The parser keeps the text upright, 180° reading as 0° and 270° as 90°,
    // and the spin style follows from that angle and the justification.
    let vertical = is_vertical(angle);
    let spin = Spin::of(vertical, style.horizontal);
    let text_angle = if vertical { 90.0 } else { 0.0 };
    let h = style.height;
    let run_at = |dx: f64, dy: f64| {
        moved(
            turned(
                style.drawn(&drawn, style.vertical, plot.overbar_ratio),
                text_angle,
            ),
            x + dx,
            y + dy,
            0.0,
        )
    };
    let (run, bounds, compared, offset, outline) = match kind {
        LabelKind::GlobalLabel => {
            // `SCH_GLOBALLABEL::GetSchematicTextOffset`.
            let margin = ratios.label_size * h;
            let shape = node.find_str("shape").unwrap_or("input");
            let pointed = matches!(shape, "input" | "bidirectional" | "tri_state");
            let horiz = margin + if pointed { h * 3.0 / 4.0 } else { 0.0 };
            let vert = h * 0.0715;
            let (dx, dy) = match spin {
                Spin::Left => (-horiz, vert),
                Spin::Up => (vert, -horiz),
                Spin::Right => (horiz, vert),
                Spin::Bottom => (vert, horiz),
            };
            // `SCH_GLOBALLABEL::CreateGraphicShape`: drawn leftward from the
            // anchor around the text box, one half-size longer for a point at
            // either end, then turned to the spin style, and stroked. The 3
            // internal units it adds on each side, and a fourth from rounding
            // the margin and pen to whole units (0.0004 mm in all at 1.27 mm),
            // are left out, so that labels stacked on the grid meet.
            let half = h / 2.0 + margin;
            let points = match shape {
                "input" | "output" => 1.0,
                "bidirectional" | "tri_state" => 2.0,
                _ => 0.0,
            };
            let reach = style.box_width(&drawn) + 2.0 * margin + style.pen + points * half;
            let across = half + style.pen;
            let outline = SymbolBounds::spanning((-reach, -across), (0.0, across));
            let quarter = match spin {
                Spin::Left => 0.0,
                Spin::Up => 270.0,
                Spin::Right => 180.0,
                Spin::Bottom => 90.0,
            };
            let line = moved(turned(outline, quarter), x, y, 0.0);
            let stroked = moved(line, 0.0, 0.0, style.stroke / 2.0);
            let run = run_at(dx, dy);
            (run, joined(run, stroked), line, (dx, dy), Some(stroked))
        }
        LabelKind::HierarchicalLabel => {
            // `SCH_HIERLABEL::GetSchematicTextOffset`, and the flag's corners
            // from its shape tables, which span the same box for every shape.
            let dist = ratios.text_offset * h + style.width;
            let half = h / 2.0;
            let (dx, dy, corner, opposite) = match spin {
                Spin::Left => (-dist, 0.0, (-2.0 * half, -half), (0.0, half)),
                Spin::Up => (0.0, -dist, (-half, -2.0 * half), (half, 0.0)),
                Spin::Right => (dist, 0.0, (0.0, -half), (2.0 * half, half)),
                Spin::Bottom => (0.0, dist, (-half, 0.0), (half, 2.0 * half)),
            };
            let run = run_at(dx, dy);
            let line = moved(SymbolBounds::spanning(corner, opposite), x, y, 0.0);
            let stroked = moved(line, 0.0, 0.0, style.stroke / 2.0);
            (
                run,
                joined(run, stroked),
                joined(run, line),
                (dx, dy),
                Some(stroked),
            )
        }
        _ => {
            // `SCH_LABEL_BASE::GetSchematicTextOffset`: off the wire by the
            // text offset and a pen width, across the text's run.
            let dist = ratios.text_offset * h + style.pen;
            let (dx, dy) = if vertical { (-dist, 0.0) } else { (0.0, -dist) };
            let run = run_at(dx, dy);
            (run, run, run, (dx, dy), None)
        }
    };
    let owner = TextOwner::Label {
        kind,
        net,
        uuid: node.find_str("uuid").map(String::from),
        at: (x, y),
        is_vertical: vertical,
    };
    Some(LabelPlacement {
        extent: TextExtent::new(owner, text, run, bounds, compared),
        field_offset: offset,
        outline,
    })
}

/// The flag KiCad draws for a directive label, without its fields.
pub struct DirectiveFlag {
    /// Centrelines of the lines drawn with a pen of `stroke_radius`.
    pub lines: Vec<((f64, f64), (f64, f64))>,
    pub stroke_radius: f64,
    /// Centre, inner and outer radius of the inked ring or dot at the end.
    pub head: Option<((f64, f64), f64, f64)>,
}

/// `SCH_DIRECTIVE_LABEL::CreateGraphicShape`, as `SCH_LABEL_BASE::Plot` draws it.
pub fn directive_flag(node: &SexpNode) -> Result<DirectiveFlag, &'static str> {
    directive_flag_with_pen(node, DEFAULT_LINE_WIDTH_MM)
}

/// Like [`directive_flag`], using `default_pen` when the label sets no
/// explicit thickness and is not bold.
pub fn directive_flag_with_pen(
    node: &SexpNode,
    default_pen: f64,
) -> Result<DirectiveFlag, &'static str> {
    let invalid = "invalid_item_geometry";
    // KiCad gives a directive label no text of its own, but would plot one.
    if node.get(1).and_then(SexpNode::as_str) != Some("") {
        return Err("directive_label_text_not_measured");
    }
    let (x, y, angle) = parse_at(node).ok_or(invalid)?;
    let length = match node.find("length") {
        Some(length) => length.get_f64(1).ok_or(invalid)?,
        None => 2.54,
    };
    if ![x, y, angle, length].into_iter().all(f64::is_finite) {
        return Err(invalid);
    }
    let style = TextStyle::with_pen(node, default_pen, false);
    let spin = Spin::of(is_vertical(angle), style.horizontal);
    // `out` along the stem from the anchor, and `across` it.
    let at = |across: f64, out: f64| {
        let quarter = match spin {
            Spin::Right => 0.0,
            Spin::Up => 90.0,
            Spin::Left => 180.0,
            Spin::Bottom => 270.0,
        };
        let (dx, dy) = turn((-across, -out), quarter);
        (x + dx, y + dy)
    };
    let stroke_radius = style.stroke / 2.0;
    let symbol = 0.508; // m_symbolSize, 20 mil
    // Half the head's length along the stem, its corners, and its ring.
    let (half, corners, ring) = match node.find_str("shape").unwrap_or("round") {
        "round" => (
            symbol,
            vec![],
            Some((symbol - stroke_radius, symbol + stroke_radius)),
        ),
        "dot" => (symbol * 0.7, vec![], Some((0.0, symbol * 0.7))),
        "diamond" => {
            let wide = 2.0 * symbol;
            let corners = vec![
                (0.0, -symbol),
                (-wide, 0.0),
                (0.0, symbol),
                (wide, 0.0),
                (0.0, -symbol),
            ];
            (symbol, corners, None)
        }
        "rectangle" => {
            let half = symbol * 0.8;
            let wide = 2.0 * half;
            let corners = vec![
                (-wide, -half),
                (-wide, half),
                (wide, half),
                (wide, -half),
                (-wide, -half),
            ];
            (half, corners, None)
        }
        _ => return Err(invalid),
    };
    let mut lines = vec![(at(0.0, 0.0), at(0.0, length - half))];
    lines.extend(corners.windows(2).map(|pair| {
        let [a, b] = [pair[0], pair[1]].map(|(across, out)| at(across, length + out));
        (a, b)
    }));
    Ok(DirectiveFlag {
        lines,
        stroke_radius,
        head: ring.map(|(inner, outer)| (at(0.0, length), inner, outer)),
    })
}

/// `DEFAULT_PIN_NAME_OFFSET`, 20 mil: the offset `LIB_SYMBOL::LIB_SYMBOL`
/// gives every symbol, so a `(pin_names …)` without `(offset …)`, or no
/// `(pin_names …)` at all, means names inside at this offset. KiCad's writer
/// leaves the offset out only when it is this default
/// (`SCH_IO_KICAD_SEXPR_LIB_CACHE::SaveSymbol`).
const DEFAULT_PIN_NAME_OFFSET_MM: f64 = 0.508;

/// The narrowest width, 50 mil, that KiCad 10 wraps a stacked pin number to.
const MIN_STACKED_WRAP_WIDTH_MM: f64 = 1.27;

/// Whether `text` has a `~{`, `_{` or `^{` that is never closed, or a `}` that
/// closes none. KiCad plots those characters literally.
fn unbalanced_markup(text: &str) -> bool {
    let (mut open, mut previous) = (0_u32, ' ');
    for c in text.chars() {
        match c {
            '{' if matches!(previous, '~' | '_' | '^') => open += 1,
            '}' if open == 0 => return true,
            '}' => open -= 1,
            _ => {}
        }
        previous = c;
    }
    open > 0
}

/// Which of a pin's two strings a [`PinText`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinTextRole {
    Name,
    Number,
}

impl PinTextRole {
    pub fn as_str(self) -> &'static str {
        match self {
            PinTextRole::Name => "name",
            PinTextRole::Number => "number",
        }
    }
}

/// The individual lines and brace strokes of a wrapped stacked pin number
/// (`SCH_PIN::PlotPinTexts`).
#[derive(Debug, Clone, PartialEq)]
pub struct StackedPinPlot {
    /// Each drawn line's ink box, half its stroke included.
    pub lines: Vec<SymbolBounds>,
    /// The eight centreline segments of the left and right (or top and bottom)
    /// braces, drawn with `brace_stroke` width.
    pub braces: [((f64, f64), (f64, f64)); 8],
    /// Plotted stroke width of `braces` in millimetres.
    pub brace_stroke: f64,
}

/// One drawn pin name or number.
#[derive(Debug, Clone, PartialEq)]
pub struct PinText {
    /// The library pin's number, which also keys its saved `(pin …)` entry.
    pub number: String,
    pub role: PinTextRole,
    /// The string as drawn: unescaped, and for a name the selected
    /// alternate's name in place of the library's.
    pub text: String,
    /// The pin's connection point on the sheet.
    pub tip: (f64, f64),
    /// The drawn string (or stacked block including its braces), half its
    /// stroke included.
    pub run: SymbolBounds,
    /// Present when a stacked pin number wraps into multiple lines with braces.
    pub stacked: Option<StackedPinPlot>,
}

/// The name a placed pin draws: the library's, or that of the alternate the
/// placed symbol selects for it (`SCH_PIN::GetShownName`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinNameChoice<'a> {
    Base,
    Alternate(&'a str),
}

/// Visible single-line pin names and numbers (including KiCad 10 stacked pin
/// numbers and their braces) of the drawn unit and body style, placed as
/// `SCH_PIN::PlotPinTexts` places them. `choice` gives each pin number's name:
/// `None` leaves the pin to the caller, and an alternate must be defined on
/// the pin and on only one drawn pin with that number. Malformed stacked pin
/// numbers, unsupported text styles and alternates that cannot be resolved are
/// errors, for the caller's coverage report.
pub fn pin_text_bounds<'a, F: Fn(&str) -> Option<PinNameChoice<'a>> + 'a>(
    lib: &'a SexpNode,
    instance: &crate::schematic::SymbolInstance,
    body_style: u32,
    default_pen: f64,
    text_offset_ratio: f64,
    choice: F,
) -> impl Iterator<Item = Result<PinText, &'static str>> + use<'a, F> {
    use crate::schematic::{lib_pin_nodes_for_body_style, parse_lib_pin};
    let show_name = lib.find("pin_names").is_none_or(|e| !flag(e, "hide"));
    let show_number = lib.find("pin_numbers").is_none_or(|e| !flag(e, "hide"));
    let inside = lib
        .find("pin_names")
        .and_then(|n| n.find_f64("offset"))
        .unwrap_or(DEFAULT_PIN_NAME_OFFSET_MM);
    let transform = instance.pin_transform();
    let rotation = instance.rotation;
    let nodes = lib_pin_nodes_for_body_style(lib, instance.unit, body_style);
    let mut drawn_numbers = std::collections::HashMap::<String, usize>::new();
    for pin in nodes.iter().filter_map(|node| parse_lib_pin(node)) {
        *drawn_numbers.entry(pin.number).or_default() += 1;
    }
    nodes
        .into_iter()
        .flat_map(move |node| {
            let Some(pin) = parse_lib_pin(node) else {
                return [Err("invalid_pin_geometry"), Ok(None)];
            };
            if pin.hidden {
                return [Ok(None), Ok(None)];
            }
            let alternate = match choice(&pin.number) {
                None => return [Ok(None), Ok(None)],
                Some(PinNameChoice::Base) => None,
                // `SCH_SYMBOL` keeps the choice by pin number, so it cannot
                // name one of two drawn pins that share the number.
                Some(PinNameChoice::Alternate(_)) if drawn_numbers[&pin.number] > 1 => {
                    return [Err("ambiguous_pin_alternate"), Ok(None)];
                }
                Some(PinNameChoice::Alternate(wanted)) => {
                    if !node
                        .find_all("alternate")
                        .iter()
                        .any(|alt| alt.get(1).and_then(SexpNode::as_str) == Some(wanted))
                    {
                        return [Err("undefined_pin_alternate"), Ok(None)];
                    }
                    Some(unescape(wanted))
                }
            };
            // An alternate changes the name only: the number and both text
            // sizes stay the library pin's.
            let text_size = |tag, visible, replaced: Option<String>| {
                let text = node.find(tag)?;
                let size = text
                    .find("effects")?
                    .find("font")?
                    .find("size")?
                    .get_f64(1)?;
                let value = match replaced {
                    Some(value) => value,
                    None => unescape(text.get(1)?.as_str()?),
                };
                (visible && size > 0.0 && value != "~" && !value.trim().is_empty())
                    .then_some((text, value, size))
            };
            let name = text_size("name", show_name, alternate);
            let number = text_size("number", show_number, None);
            let angle = pin.rotation.to_radians();
            let tip = transform_pin(pin.local_x, pin.local_y, transform);
            let root = transform_pin(
                pin.local_x + pin.length * angle.cos(),
                pin.local_y + pin.length * angle.sin(),
                transform,
            );
            let dx = root.0 - tip.0;
            let dy = root.1 - tip.1;
            let vertical = if pin.length == 0.0 {
                is_vertical(pin.rotation + rotation)
            } else {
                dy.abs() > dx.abs()
            };
            let midpoint = ((tip.0 + root.0) / 2.0, (tip.1 + root.1) / 2.0);
            // SCH_PIN::PlotPinTexts: painter clearance plus its 4 mil margin.
            let offset = ((24.0 * text_offset_ratio).round() + 4.0) * 0.0254 + default_pen;
            let both_outside = inside == 0.0 && name.is_some() && number.is_some();
            let bounds = |info: Option<(&SexpNode, String, f64)>, role: PinTextRole| {
                let Some((node, text, size)) = info else {
                    return Ok(None);
                };
                let is_name = role == PinTextRole::Name;
                checked_text(&text, node)?;
                if !is_name && text.starts_with('[') && text.ends_with(']') {
                    if text.contains(' ') || unbalanced_markup(&text) {
                        return Err("unsupported_stacked_pin_number");
                    }
                    let inner = &text[1..text.len() - 1];
                    if inner.contains(',') {
                        let items: Vec<&str> = inner.split(',').collect();
                        if items.iter().any(|item| item.is_empty()) {
                            return Err("unsupported_stacked_pin_number");
                        }
                        let inline_style = TextStyle {
                            width: size,
                            height: size,
                            stroke: default_pen,
                            pen: size / 8.0,
                            horizontal: Justify::Center,
                            vertical: Justify::Center,
                        };
                        // KiCad wraps against at least 50 mil, however short the pin.
                        let available = pin.length.max(MIN_STACKED_WRAP_WIDTH_MM);
                        if available < inline_style.box_width(&Drawn::of(&text)) {
                            // KiCad splits at every comma, so markup around one
                            // plots as literal characters.
                            if items.iter().any(|item| unbalanced_markup(item)) {
                                return Err("unsupported_stacked_pin_number");
                            }
                            let positive_side = if both_outside {
                                true
                            } else {
                                let local_vertical = is_vertical(pin.rotation);
                                let p0 = transform_pin(0.0, 0.0, transform);
                                let p1 = if local_vertical {
                                    transform_pin(-1.0, 0.0, transform)
                                } else {
                                    transform_pin(0.0, 1.0, transform)
                                };
                                if vertical {
                                    p1.0 - p0.0 > 0.0
                                } else {
                                    p1.1 - p0.1 > 0.0
                                }
                            };
                            let (run, stacked) = stacked_pin_plot(
                                &items,
                                midpoint,
                                vertical,
                                positive_side,
                                offset,
                                size,
                                default_pen,
                            );
                            return Ok(Some(PinText {
                                number: pin.number.clone(),
                                role,
                                text,
                                tip,
                                run,
                                stacked: Some(stacked),
                            }));
                        }
                    }
                }
                let (at, horizontal, vertical_justify) = if is_name && inside != 0.0 {
                    if vertical {
                        let sign = if dy < 0.0 { -1.0 } else { 1.0 };
                        (
                            (root.0, root.1 + sign * inside),
                            if sign < 0.0 {
                                Justify::Start
                            } else {
                                Justify::End
                            },
                            Justify::Center,
                        )
                    } else {
                        let sign = if dx < 0.0 { -1.0 } else { 1.0 };
                        (
                            (root.0 + sign * inside, root.1),
                            if sign > 0.0 {
                                Justify::Start
                            } else {
                                Justify::End
                            },
                            Justify::Center,
                        )
                    }
                } else {
                    let below = !is_name && both_outside;
                    let shift = if below { offset } else { -offset };
                    let at = if vertical {
                        (midpoint.0 + shift, midpoint.1)
                    } else {
                        (midpoint.0, midpoint.1 + shift)
                    };
                    (
                        at,
                        Justify::Center,
                        if below { Justify::Start } else { Justify::End },
                    )
                };
                let style = TextStyle {
                    width: size,
                    height: size,
                    // KiCad does not clamp the pen of pin text, as it does for fields.
                    stroke: default_pen,
                    pen: size / 8.0,
                    horizontal,
                    vertical: vertical_justify,
                };
                let run = moved(
                    turned(
                        style.drawn(
                            &Drawn::of(&text),
                            vertical_justify,
                            DEFAULT_OVERBAR_OFFSET_RATIO,
                        ),
                        if vertical { 90.0 } else { 0.0 },
                    ),
                    at.0,
                    at.1,
                    0.0,
                );
                Ok(Some(PinText {
                    number: pin.number.clone(),
                    role,
                    text,
                    tip,
                    run,
                    stacked: None,
                }))
            };
            [
                bounds(name, PinTextRole::Name),
                bounds(number, PinTextRole::Number),
            ]
        })
        .filter_map(Result::transpose)
}

/// Lay out a wrapped stacked pin number (`items.len() >= 2`) and its two
/// four-segment braces as `SCH_PIN::PlotPinTexts` plots them.
fn stacked_pin_plot(
    items: &[&str],
    midpoint: (f64, f64),
    vertical: bool,
    positive_side: bool,
    offset: f64,
    size: f64,
    default_pen: f64,
) -> (SymbolBounds, StackedPinPlot) {
    // KiCad 10 plots wrapped stacked pin lines and their braces at `default_pen`
    // without clamping to `size / 4` (verified against KiCad 10.0.9 SVG at 0.4 mm).
    let style = TextStyle {
        width: size,
        height: size,
        stroke: default_pen,
        pen: size / 8.0,
        horizontal: Justify::Center,
        vertical: Justify::Center,
    };
    let line_step = 1.3 * size;
    let near = offset + 0.5 * line_step;
    let stem = if vertical { midpoint.0 } else { midpoint.1 };
    let span_count = (items.len() - 1) as f64;
    let first = if positive_side {
        stem + near
    } else {
        stem - near - span_count * line_step
    };
    let last = first + span_count * line_step;
    let angle = if vertical { 90.0 } else { 0.0 };

    let mut lines = Vec::with_capacity(items.len());
    let mut max_box_width: f64 = 0.0;
    for (index, item) in items.iter().enumerate() {
        let drawn = Drawn::of(item);
        max_box_width = max_box_width.max(style.box_width(&drawn));
        let center = first + (index as f64) * line_step;
        let (x, y) = if vertical {
            (center, midpoint.1)
        } else {
            (midpoint.0, center)
        };
        let box_bounds = moved(
            turned(
                style.drawn(&drawn, Justify::Center, DEFAULT_OVERBAR_OFFSET_RATIO),
                angle,
            ),
            x,
            y,
            0.0,
        );
        lines.push(box_bounds);
    }

    let half_inner = max_box_width / 2.0 + size / 3.0;
    let half_mid = half_inner + size / 6.0;
    let half_outer = half_inner + size / 3.0;
    let span_start = first - (2.0 / 3.0) * size;
    let span_end = last;
    let span_mid = (span_start + span_end) / 2.0;

    let pt = |along: f64, across: f64| {
        if vertical {
            (across, midpoint.1 + along)
        } else {
            (midpoint.0 + along, across)
        }
    };
    let side = |sign: f64| {
        let p0 = pt(sign * half_inner, span_start);
        let p1 = pt(sign * half_mid, span_start);
        let p2 = pt(sign * half_outer, span_mid);
        let p3 = pt(sign * half_mid, span_end);
        let p4 = pt(sign * half_inner, span_end);
        [(p0, p1), (p1, p2), (p2, p3), (p3, p4)]
    };
    let [a0, a1, a2, a3] = side(-1.0);
    let [b0, b1, b2, b3] = side(1.0);
    let braces = [a0, a1, a2, a3, b0, b1, b2, b3];

    let half_stroke = default_pen / 2.0;
    let mut run = lines[0];
    for line in &lines[1..] {
        run = joined(run, *line);
    }
    for (start, end) in braces {
        let seg = SymbolBounds::spanning(start, end);
        run = joined(
            run,
            SymbolBounds {
                min_x: seg.min_x - half_stroke,
                min_y: seg.min_y - half_stroke,
                max_x: seg.max_x + half_stroke,
                max_y: seg.max_y + half_stroke,
            },
        );
    }

    (
        run,
        StackedPinPlot {
            lines,
            braces,
            brace_stroke: default_pen,
        },
    )
}

/// Ink not clipped by the text box. A single unbroken word is not wrapped,
/// even when its ink reaches past a box edge.
pub fn unwrapped_text_box_bounds(
    node: &SexpNode,
    b: SymbolBounds,
) -> Result<Option<SymbolBounds>, &'static str> {
    unwrapped_text_box_bounds_with_plot(node, b, TextPlot::default())
}

/// Like [`unwrapped_text_box_bounds`], applying the project's text pen and
/// overbar offset ratio from `plot`.
pub fn unwrapped_text_box_bounds_with_plot(
    node: &SexpNode,
    b: SymbolBounds,
    plot: TextPlot,
) -> Result<Option<SymbolBounds>, &'static str> {
    let text = unescape(
        node.get(1)
            .and_then(SexpNode::as_str)
            .ok_or("missing_text")?,
    );
    if text.trim().is_empty() {
        return Ok(None);
    }
    checked_text(&text, node)?;
    let angle = parse_at(node).map_or(0.0, |(_, _, angle)| angle);
    let style = TextStyle::with_pen(node, plot.default_pen, false);
    let (left, top, right, bottom) = if let Some(margins) = node.find("margins") {
        let margin = |i| {
            margins
                .get_f64(i)
                .filter(|m| m.is_finite())
                .ok_or("invalid_item_geometry")
        };
        (margin(1)?, margin(2)?, margin(3)?, margin(4)?)
    } else {
        // SCH_TEXTBOX::GetLegacyTextMargin rounds each term to schematic IU.
        let round = |v: f64| (v * SCHEMATIC_IU_PER_MM).round() / SCHEMATIC_IU_PER_MM;
        let width = node
            .find("stroke")
            .and_then(|s| s.find_f64("width"))
            .unwrap_or(0.0);
        let margin = round(width / 2.0) + round(style.width * 0.75);
        (margin, margin, margin, margin)
    };
    let drawn = Drawn::of(&text);
    let run_width = if angle == 90.0 {
        b.max_y - b.min_y - top - bottom
    } else {
        b.max_x - b.min_x - left - right
    };
    if text.trim().chars().any(char::is_whitespace) && style.box_width(&drawn) > run_width {
        return Err("wrapped_text_box");
    }
    let along_x = |j| match j {
        Justify::Start => b.min_x + left,
        Justify::Center => (b.min_x + b.max_x) / 2.0,
        Justify::End => b.max_x - right,
    };
    let along_y = |j| match j {
        Justify::Start => b.min_y + top,
        Justify::Center => (b.min_y + b.max_y) / 2.0,
        Justify::End => b.max_y - bottom,
    };
    let (x, y) = match angle {
        0.0 => (along_x(style.horizontal), along_y(style.vertical)),
        90.0 => (
            along_x(style.vertical),
            along_y(match style.horizontal {
                Justify::Start => Justify::End,
                Justify::End => Justify::Start,
                Justify::Center => Justify::Center,
            }),
        ),
        _ => return Err("unsupported_rotation"),
    };
    let ink = style.drawn(&drawn, style.vertical, plot.overbar_ratio);
    Ok(Some(moved(turned(ink, angle), x, y, 0.0)))
}

/// The box holding both.
fn joined(mut a: SymbolBounds, b: SymbolBounds) -> SymbolBounds {
    a.include(b.min_x, b.min_y);
    a.include(b.max_x, b.max_y);
    a
}

/// How many units a library symbol has: its highest `NAME_U_S` unit number.
pub fn unit_count(symbol: &SexpNode) -> u32 {
    let name = symbol.get(1).and_then(|n| n.as_str()).unwrap_or("");
    let base = name.rsplit(':').next().unwrap_or(name);
    symbol
        .find_all("symbol")
        .iter()
        .filter_map(|unit| {
            let rest = unit
                .get(1)?
                .as_str()?
                .strip_prefix(base)?
                .strip_prefix('_')?;
            rest.split('_').next()?.parse::<u32>().ok()
        })
        .max()
        .unwrap_or(1)
        .max(1)
}

/// `LIB_SYMBOL::LetterSubReference` with eeschema's default first id: 1 is
/// `A`, 26 is `Z`, 27 is `AA`.
fn unit_letters(unit: u32) -> String {
    let mut n = unit.max(1);
    let mut letters = Vec::new();
    while n > 0 {
        n -= 1;
        letters.push(char::from(b'A' + (n % 26) as u8));
        n /= 26;
    }
    letters.iter().rev().collect()
}

/// How KiCad formats a multi-unit reference suffix from
/// `schematic.subpart_id_separator` and `schematic.subpart_first_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitNotation {
    pub separator: u32,
    pub first_id: u32,
}

impl Default for UnitNotation {
    fn default() -> Self {
        Self {
            separator: 0,
            first_id: u32::from('A'),
        }
    }
}

impl UnitNotation {
    /// Normalize `separator` and `first_id` to KiCad's accepted ranges,
    /// falling back to defaults when out of range.
    pub fn new(separator: u32, first_id: u32) -> Self {
        let default = Self::default();
        Self {
            separator: if (0..=126).contains(&separator) {
                separator
            } else {
                default.separator
            },
            first_id: if (u32::from('1')..=u32::from('z')).contains(&first_id) {
                first_id
            } else {
                default.first_id
            },
        }
    }

    /// `SCH_SYMBOL::GetRef` with the unit: `reference`, followed by the
    /// [`Self::unit_suffix`] of `unit` when `lib_symbol` has several units.
    pub fn reference(
        self,
        lib_symbol: &SexpNode,
        reference: &str,
        unit: u32,
    ) -> Result<String, &'static str> {
        if unit_count(lib_symbol) < 2 {
            return Ok(reference.to_owned());
        }
        let suffix = self.unit_suffix(lib_symbol, unit)?;
        Ok(format!("{reference}{suffix}"))
    }

    /// Format the suffix appended to a multi-unit symbol's reference, using
    /// the last `(unit_name ...)` record across matching sub-symbols for `unit`
    /// when non-empty, or `self` otherwise.
    pub fn unit_suffix(self, lib_symbol: &SexpNode, unit: u32) -> Result<String, &'static str> {
        if unit < 1 {
            return Ok(String::new());
        }
        if lib_symbol.find("unit_name").is_some() {
            return Err("symbol_unit_suffix_not_measured");
        }
        let mut display_name = None;
        for sub in lib_symbol.find_all("symbol") {
            let matches_unit = sub
                .get(1)
                .and_then(SexpNode::as_str)
                .and_then(crate::schematic::parse_subsymbol_unit)
                == Some(unit);
            if !matches_unit {
                continue;
            }
            for record in sub.find_all("unit_name") {
                let Some(name) = record.children().and_then(|c| match c {
                    [_, SexpNode::Str(name)] => Some(name.as_str()),
                    _ => None,
                }) else {
                    return Err("symbol_unit_suffix_not_measured");
                };
                display_name = (!name.is_empty()).then_some(name);
            }
        }
        let notation = Self::new(self.separator, self.first_id);
        let mut suffix = String::new();
        if notation.separator != 0
            && let Some(sep) = char::from_u32(notation.separator)
        {
            suffix.push(sep);
        }
        match display_name {
            Some(name) => suffix.push_str(name),
            None if (u32::from('1')..=u32::from('9')).contains(&notation.first_id) => {
                suffix.push_str(&unit.to_string());
            }
            None => {
                let mut letters = Vec::new();
                let mut rest = unit;
                loop {
                    let digit = (rest - 1) % 26;
                    if let Some(ch) = char::from_u32(notation.first_id + digit) {
                        letters.push(ch);
                    }
                    rest = (rest - digit) / 26;
                    if rest == 0 {
                        break;
                    }
                }
                suffix.extend(letters.into_iter().rev());
            }
        }
        Ok(suffix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_sexp;

    #[test]
    fn note_style_and_broken_geometry_are_disclosed() {
        for (source, expected) in [
            (
                r#"(text "A" (at 0 0 0) (effects (font (face "Custom") (size 1.27 1.27))))"#,
                "unsupported_text_style",
            ),
            (
                r#"(text "A" (at 0 0 0) (effects (font (size 1.27 1.27) (line_spacing 1.2))))"#,
                "unsupported_text_style",
            ),
            (
                r#"(text "A" (at 0 0 0) (effects (font (size 1.27 1.27)) (justify mirror)))"#,
                "unsupported_text_style",
            ),
            (
                r#"(text (at 0 0 0) (effects (font (size 1.27 1.27))))"#,
                "missing_text",
            ),
            (
                r#"(text "A" (at 0 0) (effects (font (size 1.27 1.27))))"#,
                "invalid_position",
            ),
            (
                r#"(text "A" (at NaN 0 0) (effects (font (size 1.27 1.27))))"#,
                "invalid_position",
            ),
            (
                r#"(text "A" (at 1000000000 0 0) (effects (font (size 1.27 1.27))))"#,
                "invalid_position",
            ),
            (
                r#"(text "A" (at 0 0 0) (effects (font (bold yes))))"#,
                "invalid_font_size",
            ),
            (
                r#"(text "A" (at 0 0 0) (effects (font (size 1.27 0))))"#,
                "invalid_font_size",
            ),
            (
                r#"(text "A" (at 0 0 0) (effects (font (size 1.27 1.27) (thickness NaN))))"#,
                "invalid_text_geometry",
            ),
            (
                r#"(text "A" (at 0 0 0) (effects (font (size 1.27 500))))"#,
                "invalid_font_size",
            ),
        ] {
            assert_eq!(
                free_note_bounds(&parse_sexp(source).unwrap()).unwrap_err(),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn blank_notes_and_each_markup_form_are_distinguished() {
        for text in ["", " ", "{space}\n{space}"] {
            let text = text.replace('\n', "\\n");
            let source = format!(r#"(text "{text}" (at 0 0 0) (effects (font (size 1.27 1.27))))"#);
            assert!(
                free_note_bounds(&parse_sexp(&source).unwrap())
                    .unwrap()
                    .is_none()
            );
        }
        for text in ["V_{OUT}", "~{RST}", "x^{2}"] {
            let source = format!(r#"(text "{text}" (at 0 0 0) (effects (font (size 1.27 1.27))))"#);
            assert_eq!(
                free_note_bounds(&parse_sexp(&source).unwrap()).unwrap_err(),
                "unsupported_markup",
                "{text}"
            );
        }
    }

    #[test]
    fn note_bounds_use_font_width_and_height_in_file_order() {
        let measure = |height, width| {
            let source =
                format!(r#"(text "A\nA" (at 0 0 0) (effects (font (size {height} {width}))))"#);
            free_note_bounds(&parse_sexp(&source).unwrap())
                .unwrap()
                .unwrap()
        };
        let square = measure(1.27, 1.27);
        let wide = measure(1.27, 2.54);
        assert_eq!(wide.height(), square.height());
        assert!(wide.width() > square.width());
        let tall = measure(2.54, 1.27);
        assert_eq!(tall.width(), square.width());
        assert!(tall.height() > square.height());
    }

    #[test]
    fn markup_braces_are_not_drawn() {
        let count = |t: &str| Drawn::of(t).chars.len();
        assert_eq!(count("~{RESET}"), 5);
        assert_eq!(count("V_{OUT}"), 4);
        assert_eq!(count("x^{2}"), 2);
        // A tilde or brace outside markup is drawn as written.
        assert_eq!(count("A~B"), 3);
        assert_eq!(count("a}b"), 3);
        assert!(Drawn::of("~{CS}").overbar());
        assert!(!Drawn::of("V_{OUT}").overbar());
        // V, then O, U and T at 0.8, less the gap after the last at its size.
        let advance = Drawn::of("V_{OUT}").advance();
        assert!((advance - ((18.0 + 0.8 * (22.0 + 22.0 + 16.0)) / 21.0 - 0.8 * 0.2)).abs() < 1e-12);
    }

    #[test]
    fn subscript_takes_precedence_until_its_markup_closes() {
        for text in ["_{^{1111}}", "^{_{1111}}", "~{_{^{1111}}}"] {
            assert!(
                Drawn::of(text)
                    .chars
                    .iter()
                    .all(|(_, script, _)| *script == Script::Sub)
            );
        }
        let scripts: Vec<_> = Drawn::of("^{A_{B}C}D")
            .chars
            .into_iter()
            .map(|(_, script, _)| script)
            .collect();
        assert_eq!(
            scripts,
            [Script::Super, Script::Sub, Script::Super, Script::Line]
        );
    }

    #[test]
    fn escapes_read_as_kicad_reads_them() {
        assert_eq!(unescape("SDA{slash}SCL"), "SDA/SCL");
        assert_eq!(unescape("A{lt}B{gt}{dblquote}"), "A<B>\"");
        assert_eq!(unescape("~{RESET}"), "~{RESET}");
        assert_eq!(unescape("${REF}"), "${REF}");
        assert_eq!(unescape("~{slash}"), "~{slash}");
        assert_eq!(unescape("${slash}"), "${slash}");
        assert_eq!(unescape("^{slash}"), "^{slash}");
        assert_eq!(unescape("_{slash}"), "_{slash}");
        assert_eq!(unescape("{unknown}"), "{unknown}");
        assert_eq!(unescape("open{"), "open{");
    }

    #[test]
    fn the_band_reaches_as_far_as_the_strings_glyphs() {
        let reach = |t: &str| Drawn::of(t).reach(DEFAULT_OVERBAR_OFFSET_RATIO);
        assert_eq!(reach("R10"), (20.0 / 21.0, 1.0 / 21.0));
        assert_eq!(reach("NRST_CH347"), (21.0 / 21.0, 3.0 / 21.0));
        assert_eq!(reach("SDA/SCL"), (21.0 / 21.0, 6.0 / 21.0));
        assert_eq!(reach("Conn_01x02 (J1)"), (23.0 / 21.0, 9.0 / 21.0));
        assert_eq!(reach("~{RESET}").0, 1.23);
        assert_eq!(reach("nc"), (13.0 / 21.0, 1.0 / 21.0));
        // `STROKE_FONT::GetTextAsGlyphs`: 0.8 high, 0.28 up or 0.12 down.
        let (top, _) = reach("x^{N}");
        assert!((top - (0.28 + 0.8 * 20.0 / 21.0)).abs() < 1e-12, "{top}");
        let (_, foot) = reach("V_{N}");
        assert!((foot - (0.12 + 0.8 / 21.0)).abs() < 1e-12, "{foot}");
    }

    #[test]
    fn units_are_lettered_as_eeschema_letters_them() {
        assert_eq!(unit_letters(1), "A");
        assert_eq!(unit_letters(2), "B");
        assert_eq!(unit_letters(26), "Z");
        assert_eq!(unit_letters(27), "AA");
    }

    /// One placed symbol with these properties, written here: no tool sets a
    /// field's `show_name` or makes it private, and KiCad writes no field
    /// without a position.
    fn field_extents(properties: &str) -> Vec<TextExtent> {
        let sheet = format!(
            "(kicad_sch (lib_symbols) (symbol (lib_id \"Device:R\") (at 100 50 0) (unit 1) \
             (uuid \"u\") {properties}))"
        );
        text_extents(&parse_sexp(&sheet).unwrap(), LabelRatios::default())
    }

    #[test]
    fn hidden_private_and_empty_fields_draw_nothing_and_a_shown_name_is_drawn() {
        let texts = field_extents(
            "(property \"Reference\" \"R1\" (at 102 50 0) (effects (font (size 1.27 1.27)))) \
             (property \"Value\" \"\" (at 100 52 0) (effects (font (size 1.27 1.27)))) \
             (property \"Footprint\" \"R_0603\" (at 100 54 0) (hide yes) (effects (font (size 1.27 1.27)))) \
             (property \"Datasheet\" \"x\" (at 100 56 0) (effects (font (size 1.27 1.27)) hide)) \
             (property \"MPN\" \"RC0603\" (at 100 58 0) (show_name yes) (effects (font (size 1.27 1.27)))) \
             (property \"Note\" \"\" (at 100 60 0) (show_name yes) (effects (font (size 1.27 1.27)))) \
             (property private \"Secret\" \"S\" (at 100 62 0) (effects (font (size 1.27 1.27))))",
        )
        .into_iter()
        .map(|e| e.text)
        .collect::<Vec<_>>();
        assert_eq!(texts, ["R1", "MPN: RC0603", "Note: "]);
    }

    #[test]
    fn a_field_without_a_position_is_not_measured() {
        assert!(field_extents("(property \"Reference\" \"R1\")").is_empty());
    }

    #[test]
    fn a_glyph_beyond_the_table_is_taken_as_x() {
        let (euro, x) = (Drawn::of("\u{20ac}"), Drawn::of("X"));
        assert_eq!(euro.travel(), x.travel());
        assert_eq!(euro.ink(), x.ink());
        assert_eq!(
            euro.reach(DEFAULT_OVERBAR_OFFSET_RATIO),
            x.reach(DEFAULT_OVERBAR_OFFSET_RATIO)
        );
    }

    #[test]
    fn a_string_of_spaces_or_nothing_draws_no_ink() {
        for text in ["", "  "] {
            let drawn = Drawn::of(text);
            assert_eq!(drawn.ink(), (0.0, 0.0), "{text:?}");
            assert_eq!(
                drawn.reach(DEFAULT_OVERBAR_OFFSET_RATIO),
                (20.0 / 21.0, 1.0 / 21.0),
                "{text:?}"
            );
        }
    }

    /// Capitals fill the cell, and the pen adds half itself either side: a
    /// thickness of its own, else the default line, never more than a
    /// quarter of the size (`ClampTextPenSize`). The sheet is written here, as
    /// no tool sets a label's size or thickness.
    #[test]
    fn the_pen_is_its_thickness_or_the_default_clamped_to_the_size() {
        let band = |font: &str| {
            let sheet = format!(
                "(kicad_sch (label \"NET\" (at 0 0 0) (effects (font {font}) (justify left bottom))))"
            );
            let e = &text_extents(&parse_sexp(&sheet).unwrap(), LabelRatios::default())[0];
            e.run.max_y - e.run.min_y
        };
        for (font, expected) in [
            ("(size 0.5 0.5)", 0.5 + 0.125),
            ("(size 1.27 1.27) (thickness 0.3)", 1.27 + 0.3),
            ("(size 1.27 1.27) (thickness 0)", 1.27 + 0.1524),
        ] {
            assert!(
                (band(font) - expected).abs() < 1e-9,
                "{font}: {}",
                band(font)
            );
        }
    }

    /// The sheet is written here, as no tool makes a label bold.
    #[test]
    fn bold_text_draws_a_wider_pen() {
        let length = |font: &str| {
            let sheet = format!(
                "(kicad_sch (label \"NET\" (at 0 0 0) (effects (font (size 1.27 1.27){font}) (justify left bottom))))"
            );
            let e = &text_extents(&parse_sexp(&sheet).unwrap(), LabelRatios::default())[0];
            e.run.max_x - e.run.min_x
        };
        // A stroke of 1.27/5 against one of the 0.1524 default line.
        let widened = length(" (bold yes)") - length("");
        assert!((widened - (1.27 / 5.0 - 0.1524)).abs() < 1e-6, "{widened}");
    }

    #[test]
    fn library_text_bounds_match_kicad_10_svg_oracle() {
        // Ground-truth stroked-text bboxes (relative to transformed anchor) from
        // `kicad-cli sch export svg --exclude-drawing-sheet` (KiCad 10.0.8) for
        // `(text "ABCdg" (at 2.54 1.27 A) (effects (font (size 1.27 1.27)) ...))`.
        // Each tuple: (raw_angle, justify, sym_rot, mirror_x, mirror_y, expected_dx0, dx1, dy0, dy1)
        // where expected values are the SVG stroke extents padded by half pen (0.0762 mm).
        let half_pen = DEFAULT_LINE_WIDTH_MM / 2.0;
        type OracleCase = (i32, &'static str, f64, bool, bool, (f64, f64, f64, f64));
        let cases: &[OracleCase] = &[
            // A=0: top/bottom across 0, 180, 270, mirror x, mirror y, 90 + mirror y
            (
                0,
                "top",
                0.0,
                false,
                false,
                (-2.8424, 2.6609, 0.0524, 1.7458),
            ),
            (
                0,
                "top",
                180.0,
                false,
                false,
                (-2.8424, 2.6609, 0.0524, 1.7458),
            ),
            (
                0,
                "top",
                270.0,
                false,
                false,
                (0.0524, 1.7458, -2.6610, 2.8423),
            ),
            (
                0,
                "top",
                0.0,
                true,
                false,
                (-2.8424, 2.6609, -1.4335, 0.2599),
            ),
            (
                0,
                "top",
                90.0,
                false,
                true,
                (0.0524, 1.7458, -2.6610, 2.8423),
            ),
            (
                0,
                "bottom",
                180.0,
                false,
                false,
                (-2.8424, 2.6609, -1.4335, 0.2599),
            ),
            (
                0,
                "bottom",
                270.0,
                false,
                false,
                (-1.4335, 0.2599, -2.6610, 2.8423),
            ),
            (
                0,
                "bottom",
                90.0,
                false,
                true,
                (-1.4335, 0.2599, -2.6610, 2.8423),
            ),
            // A=900: top/bottom across 0, 90, 180, 90 + mirror x, 0 + mirror y
            (
                900,
                "top",
                0.0,
                false,
                false,
                (0.0524, 1.7458, -2.6610, 2.8423),
            ),
            (
                900,
                "top",
                90.0,
                false,
                false,
                (-2.8424, 2.6609, 0.0524, 1.7458),
            ),
            (
                900,
                "top",
                180.0,
                false,
                false,
                (0.0524, 1.7458, -2.6610, 2.8423),
            ),
            (
                900,
                "top",
                90.0,
                true,
                false,
                (-2.8424, 2.6609, -1.4335, 0.2599),
            ),
            (
                900,
                "top",
                0.0,
                false,
                true,
                (-1.4335, 0.2599, -2.6610, 2.8423),
            ),
            (
                900,
                "bottom",
                90.0,
                true,
                false,
                (-2.8424, 2.6609, 0.0524, 1.7458),
            ),
            // A=1800 and A=2700: KiCad plots all non-zero quarter-turns identically to 900
            (
                1800,
                "",
                0.0,
                false,
                false,
                (-0.6905, 1.0029, -2.6610, 2.8423),
            ),
            (
                1800,
                "left",
                0.0,
                false,
                false,
                (-0.6905, 1.0029, -5.7245, -0.2212),
            ),
            (
                1800,
                "right",
                90.0,
                false,
                false,
                (0.2211, 5.7244, -0.6905, 1.0029),
            ),
            (
                2700,
                "",
                0.0,
                false,
                false,
                (-0.6905, 1.0029, -2.6610, 2.8423),
            ),
            (
                2700,
                "left",
                0.0,
                false,
                false,
                (-0.6905, 1.0029, -5.7245, -0.2212),
            ),
            (
                2700,
                "right",
                0.0,
                false,
                false,
                (-0.6905, 1.0029, 0.4025, 5.9058),
            ),
            (
                2700,
                "left bottom",
                270.0,
                false,
                true,
                (-5.9059, -0.4026, 0.0524, 1.7458),
            ),
        ];
        for &(angle, just, rot, mx, my, (ex0, ex1, ey0, ey1)) in cases {
            let j = if just.is_empty() {
                String::new()
            } else {
                format!(" (justify {just})")
            };
            let src = format!(
                r#"(text "ABCdg" (at 2.54 1.27 {angle}) (effects (font (size 1.27 1.27)){j}))"#
            );
            let node = parse_sexp(&src).unwrap();
            let t = PinTransform {
                comp_x: 50.8,
                comp_y: 50.8,
                rotation_deg: rot,
                mirror_x: mx,
                mirror_y: my,
            };
            let anchor = transform_pin(2.54, 1.27, t);
            let got = library_text_bounds(&node, t).unwrap().unwrap();
            let rel = (
                got.min_x - anchor.0,
                got.max_x - anchor.0,
                got.min_y - anchor.1,
                got.max_y - anchor.1,
            );
            let exp = (
                ex0 - half_pen,
                ex1 + half_pen,
                ey0 - half_pen,
                ey1 + half_pen,
            );
            let err = (rel.0 - exp.0)
                .abs()
                .max((rel.1 - exp.1).abs())
                .max((rel.2 - exp.2).abs())
                .max((rel.3 - exp.3).abs());
            assert!(
                err < 0.02,
                "angle={angle} just={just:?} rot={rot} mx={mx} my={my}: got={rel:?} exp={exp:?} err={err:.4}"
            );
        }

        let t0 = PinTransform {
            comp_x: 50.8,
            comp_y: 50.8,
            rotation_deg: 0.0,
            mirror_x: false,
            mirror_y: false,
        };
        // Private/hidden text draws no ink; non-quarter-turn angle and markup are rejected.
        let hidden = parse_sexp(
            r#"(text "HIDDEN" (at 0 0 0) (effects (font (size 1.27 1.27)) (hide yes)))"#,
        )
        .unwrap();
        assert_eq!(library_text_bounds(&hidden, t0), Ok(None));
        let diag =
            parse_sexp(r#"(text "DIAG" (at 0 0 450) (effects (font (size 1.27 1.27))))"#).unwrap();
        assert_eq!(
            library_text_bounds(&diag, t0),
            Err("library_symbol_graphic_text_not_measured")
        );
        for marked in ["~{EN}", "x^{2}", "V_{cc}"] {
            let node = parse_sexp(&format!(
                r#"(text "{marked}" (at 0 0 0) (effects (font (size 1.27 1.27))))"#
            ))
            .unwrap();
            assert_eq!(
                library_text_bounds(&node, t0),
                Err("unsupported_markup"),
                "{marked}"
            );
        }
    }

    #[test]
    fn unit_notation_formats_units_and_validates_unit_names() {
        let lib = parse_sexp(
            r#"(symbol "Demo:Quad"
                (symbol "Quad_1_1")
                (symbol "Quad_2_1")
            )"#,
        )
        .unwrap();
        type NotationCase = (u32, u32, &'static [(u32, &'static str)]);
        let cases: &[NotationCase] = &[
            (
                0,
                u32::from('A'),
                &[
                    (1, "A"),
                    (2, "B"),
                    (26, "Z"),
                    (27, "AA"),
                    (52, "AZ"),
                    (53, "BA"),
                ],
            ),
            (
                u32::from('-'),
                u32::from('a'),
                &[
                    (1, "-a"),
                    (2, "-b"),
                    (26, "-z"),
                    (27, "-aa"),
                    (52, "-az"),
                    (53, "-ba"),
                ],
            ),
            (
                0,
                u32::from('B'),
                &[(1, "B"), (2, "C"), (26, "["), (27, "BB"), (53, "CB")],
            ),
            (
                u32::from('.'),
                u32::from('1'),
                &[(1, ".1"), (2, ".2"), (26, ".26"), (27, ".27"), (53, ".53")],
            ),
            (
                0,
                u32::from('9'),
                &[(1, "1"), (2, "2"), (26, "26"), (27, "27"), (53, "53")],
            ),
            (
                0,
                u32::from(':'),
                &[(1, ":"), (2, ";"), (27, "::"), (53, ";:")],
            ),
            (
                0,
                u32::from('z'),
                &[(1, "z"), (2, "{"), (26, "\u{93}"), (27, "zz"), (53, "{z")],
            ),
            // Out-of-range settings fall back to defaults.
            (127, u32::from('0'), &[(1, "A"), (2, "B")]),
            (0, 123, &[(1, "A"), (2, "B")]),
        ];
        for &(sep, first_id, expected) in cases {
            let notation = UnitNotation::new(sep, first_id);
            for &(unit, suffix) in expected {
                assert_eq!(
                    notation.unit_suffix(&lib, unit).unwrap(),
                    suffix,
                    "sep={sep} first_id={first_id} unit={unit}"
                );
            }
            assert_eq!(notation.unit_suffix(&lib, 0).unwrap(), "");
        }

        // Last matching unit_name wins across sub-symbols (_1_0, _1_1, _1_2);
        // empty clears back to notation.
        let named = parse_sexp(
            r#"(symbol "Demo:Dual"
                (symbol "Dual_1_0" (unit_name "Common"))
                (symbol "Dual_1_1" (unit_name "First"))
                (symbol "Dual_1_2" (unit_name "Second"))
                (symbol "Dual_2_1" (unit_name "Alpha") (unit_name ""))
                (symbol "Dual_3_0" (unit_name "OnlyCommon"))
            )"#,
        )
        .unwrap();
        let dot_1 = UnitNotation::new(u32::from('.'), u32::from('1'));
        assert_eq!(dot_1.unit_suffix(&named, 1).unwrap(), ".Second");
        assert_eq!(dot_1.unit_suffix(&named, 2).unwrap(), ".2");
        assert_eq!(dot_1.unit_suffix(&named, 3).unwrap(), ".OnlyCommon");

        // Parent-level and malformed unit_name records are refused.
        for bad in [
            r#"(symbol "Demo:Bad" (unit_name "Parent") (symbol "Bad_1_1"))"#,
            r#"(symbol "Demo:Bad" (symbol "Bad_1_1" (unit_name)))"#,
            r#"(symbol "Demo:Bad" (symbol "Bad_1_1" (unit_name 123)))"#,
            r#"(symbol "Demo:Bad" (symbol "Bad_1_1" (unit_name "A" "extra")))"#,
        ] {
            let tree = parse_sexp(bad).unwrap();
            assert_eq!(
                UnitNotation::default().unit_suffix(&tree, 1),
                Err("symbol_unit_suffix_not_measured"),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_global_labels_bounds_hold_an_overbar_past_its_outline() {
        let sheet = parse_sexp(
            r#"(kicad_sch (global_label "~{AB}" (shape input) (at 50 50 0) (effects (font (size 1.27 1.27)) (justify left))))"#,
        )
        .unwrap();
        // KiCad 10.0.9 SVG ink at small `label_size_ratio`s and the default overbar
        // offset. The overbar is the top edge, the outline the other three.
        for (label_size, expected) in [
            (0.0, [49.9238, 48.9716, 53.4513, 50.8703]),
            (0.1, [49.9238, 48.9716, 53.8323, 50.9973]),
        ] {
            let ratios = LabelRatios {
                label_size,
                ..LabelRatios::default()
            };
            let b = text_extents(&sheet, ratios)[0].bounds;
            for (got, want) in [b.min_x, b.min_y, b.max_x, b.max_y]
                .into_iter()
                .zip(expected)
            {
                assert!(
                    (got - want).abs() < 0.01,
                    "{label_size}: {b:?} vs {expected:?}"
                );
            }
        }
    }

    #[test]
    fn text_plot_pen_and_overbar_match_kicad_10_0_9_svg() {
        let near_box = |got: SymbolBounds, exp: [f64; 4], ctx: &str| {
            let actual = [got.min_x, got.min_y, got.max_x, got.max_y];
            for (a, e) in actual.into_iter().zip(exp) {
                assert!(
                    (a - e).abs() < 0.005,
                    "{ctx}: got {actual:?} vs expected {exp:?}"
                );
            }
        };

        // default_line_thickness (5, 6, 12, 20 mil) on a local label; 20 mil clamps at 0.3175.
        let lbl = parse_sexp(
            r#"(label "AB" (at 50 50 0) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )
        .unwrap();
        for (mils, exp) in [
            (5.0, [50.1409, 48.155, 52.2636, 49.552]),
            (6.0, [50.1449, 48.141, 52.293, 49.5634]),
            (12.0, [50.169, 48.0569, 52.4695, 49.6317]),
            (20.0, [50.171, 48.0499, 52.4842, 49.6374]),
        ] {
            let plot = TextPlot {
                default_pen: mils * 0.0254,
                overbar_ratio: DEFAULT_OVERBAR_OFFSET_RATIO,
            };
            let p =
                label_placement_with_plot(&lbl, LabelKind::NetLabel, LabelRatios::default(), plot)
                    .unwrap();
            near_box(p.extent.run, exp, &format!("local label {mils} mil"));
        }

        // Bold and explicit thickness ignore default_line_thickness.
        for (font, exp) in [
            (
                "(size 1.27 1.27) (bold yes)",
                [50.161, 48.9272, 52.4107, 50.4512],
            ),
            (
                "(size 1.27 1.27) (thickness 0.2)",
                [50.1524, 48.9571, 52.3481, 50.4271],
            ),
        ] {
            let note = parse_sexp(&format!(
                r#"(text "AB" (at 50 50 0) (effects (font {font}) (justify left)))"#
            ))
            .unwrap();
            for mils in [5.0, 12.0, 20.0] {
                let got = free_note_bounds_with_pen(&note, mils * 0.0254)
                    .unwrap()
                    .unwrap();
                near_box(got, exp, &format!("note {font} at {mils} mil"));
            }
        }

        // Floor order at size 0.2 mm: non-field items floor AFTER clamp (0.0847 mm),
        // while fields floor BEFORE clamp (0.05 mm).
        let small_lbl = parse_sexp(
            r#"(label "AB" (at 50 50 0) (effects (font (size 0.2 0.2)) (justify left bottom)))"#,
        )
        .unwrap();
        let small_lbl_plot = TextPlot {
            default_pen: 12.0 * 0.0254,
            overbar_ratio: DEFAULT_OVERBAR_OFFSET_RATIO,
        };
        let p = label_placement_with_plot(
            &small_lbl,
            LabelKind::NetLabel,
            LabelRatios::default(),
            small_lbl_plot,
        )
        .unwrap();
        near_box(
            p.extent.run,
            [50.0324, 49.6737, 50.4314, 49.9584],
            "small label 0.2mm floors at 0.0847",
        );

        let small_field = parse_sexp(
            r#"(property "Sheetname" "AB" (at 74.92 67.85 0) (effects (font (size 0.2 0.2)) (justify left bottom)))"#,
        )
        .unwrap();
        let sf_got = saved_field_bounds_with_plot(
            &small_field,
            (0.0, 0.0),
            TextPlot {
                default_pen: 12.0 * 0.0254,
                overbar_ratio: DEFAULT_OVERBAR_OFFSET_RATIO,
            },
        )
        .unwrap()
        .unwrap();
        assert!(
            ((sf_got.max_y - sf_got.min_y) - (0.2 + 0.05)).abs() < 0.01,
            "small field height at 0.2 mm should use 0.05 mm stroke: {sf_got:?}"
        );
        let sf_style = TextStyle::with_pen(&small_field, 12.0 * 0.0254, true);
        assert!((sf_style.stroke - 0.05).abs() < 1e-9, "{}", sf_style.stroke);

        // saved_field_bounds_with_plot on sheet Sheetname "~{SH}" (KiCad 10.0.9 SVG).
        let sh_field = parse_sexp(
            r#"(property "Sheetname" "~{SH}" (at 50 45 0) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )
        .unwrap();
        for (mils, ratio, exp) in [
            (12.0, 2.0, [50.1751, 42.0758, 52.7659, 44.981]),
            (6.0, -0.5, [50.151, 43.4903, 52.5894, 45.4873]),
        ] {
            let got = saved_field_bounds_with_plot(
                &sh_field,
                (0.0, 0.0),
                TextPlot {
                    default_pen: mils * 0.0254,
                    overbar_ratio: ratio,
                },
            )
            .unwrap()
            .unwrap();
            near_box(
                got,
                exp,
                &format!("Sheetname ~{{SH}} {mils} mil ratio={ratio}"),
            );
        }

        // hierarchical_label "~{AB}" (KiCad 10.0.9 SVG).
        let hl = parse_sexp(
            r#"(hierarchical_label "~{AB}" (shape input) (at 50 50 0) (effects (font (size 1.27 1.27)) (justify left)))"#,
        )
        .unwrap();
        for (mils, ratio, exp) in [
            (12.0, 2.0, [49.8476, 47.8188, 54.045, 50.7874]),
            (6.0, -0.5, [49.9238, 49.2333, 53.8685, 51.2303]),
        ] {
            let placed = label_placement_with_plot(
                &hl,
                LabelKind::HierarchicalLabel,
                LabelRatios::default(),
                TextPlot {
                    default_pen: mils * 0.0254,
                    overbar_ratio: ratio,
                },
            )
            .unwrap();
            near_box(
                placed.extent.bounds,
                exp,
                &format!("hier_label ~{{AB}} {mils} mil ratio={ratio}"),
            );
        }

        let small_field_explicit = parse_sexp(
            r#"(property "Value" "AB" (at 80 50 0) (effects (font (size 1.27 1.27) (thickness 0.01)) (justify left)))"#,
        )
        .unwrap();
        let sfe_got =
            saved_field_bounds_with_plot(&small_field_explicit, (0.0, 0.0), TextPlot::default())
                .unwrap()
                .unwrap();
        assert!(
            ((sfe_got.max_y - sfe_got.min_y) - (1.27 + DEFAULT_PLOT_MIN_PEN_MM)).abs() < 0.01,
            "explicit 0.01 thickness field should floor to 0.0847: {sfe_got:?}"
        );
        let sfe_style = TextStyle::with_pen(&small_field_explicit, 0.1524, true);
        assert!(
            (sfe_style.stroke - DEFAULT_PLOT_MIN_PEN_MM).abs() < 1e-9,
            "{}",
            sfe_style.stroke
        );

        // Overbar ratio: positive, negative, space-only, and nested sub/superscripts.
        let ov_lbl = parse_sexp(
            r#"(label "~{AB}" (at 50 50 0) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )
        .unwrap();
        for (ratio, exp) in [
            (0.0, [50.1449, 48.141, 52.408, 49.5634]),
            (0.5, [50.1449, 48.141, 52.408, 49.5634]),
            (1.23, [50.1449, 47.7885, 52.408, 49.5634]),
            (2.0, [50.1449, 46.8106, 52.408, 49.5634]),
            (-1.0, [50.1449, 48.141, 52.408, 50.773]),
        ] {
            let plot = TextPlot {
                default_pen: DEFAULT_LINE_WIDTH_MM,
                overbar_ratio: ratio,
            };
            let p = label_placement_with_plot(
                &ov_lbl,
                LabelKind::NetLabel,
                LabelRatios::default(),
                plot,
            )
            .unwrap();
            near_box(p.extent.run, exp, &format!("overbar ~{{AB}} ratio={ratio}"));
        }

        let space_ov = parse_sexp(
            r#"(label "~{ }" (at 50 50 0) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )
        .unwrap();
        for (ratio, exp) in [
            (1.23, [50.151, 47.7885, 51.017, 47.9409]),
            (2.0, [50.151, 46.8106, 51.017, 46.963]),
            (-0.5, [50.151, 49.9856, 51.017, 50.138]),
        ] {
            let plot = TextPlot {
                default_pen: DEFAULT_LINE_WIDTH_MM,
                overbar_ratio: ratio,
            };
            let p = label_placement_with_plot(
                &space_ov,
                LabelKind::NetLabel,
                LabelRatios::default(),
                plot,
            )
            .unwrap();
            near_box(p.extent.run, exp, &format!("overbar ~{{ }} ratio={ratio}"));
        }

        let sub_ov = parse_sexp(
            r#"(label "_{~{A}}" (at 50 50 0) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )
        .unwrap();
        let p = label_placement_with_plot(
            &sub_ov,
            LabelKind::NetLabel,
            LabelRatios::default(),
            TextPlot {
                default_pen: DEFAULT_LINE_WIDTH_MM,
                overbar_ratio: -0.5,
            },
        )
        .unwrap();
        near_box(
            p.extent.run,
            [50.1207, 48.5353, 50.9504, 50.138],
            "nested _{~{A}} at -0.5",
        );

        // Unwrapped text_box: omitted stroke uses 0 mm border for legacy margin;
        // overbar_offset_ratio moves ink without changing margins.
        let tb_omitted = parse_sexp(
            r#"(text_box "AB" (at 50 50 0) (size 20 10) (fill (type none)) (effects (font (size 1.27 1.27)) (justify left top)))"#,
        )
        .unwrap();
        let tb_bounds = SymbolBounds::spanning((50.0, 50.0), (70.0, 60.0));
        for (mils, exp) in [
            (6.0, [51.0974, 50.9287, 53.2455, 52.3511]),
            (12.0, [51.1215, 50.8446, 53.422, 52.4194]),
        ] {
            let got = unwrapped_text_box_bounds_with_plot(
                &tb_omitted,
                tb_bounds,
                TextPlot {
                    default_pen: mils * 0.0254,
                    overbar_ratio: DEFAULT_OVERBAR_OFFSET_RATIO,
                },
            )
            .unwrap()
            .unwrap();
            near_box(got, exp, &format!("text_box omitted stroke {mils} mil"));
        }

        let tb_ov = parse_sexp(
            r#"(text_box "~{AB}" (at 50 50 0) (size 20 10) (stroke (width 0) (type solid)) (fill (type none)) (effects (font (size 1.27 1.27)) (justify left top)))"#,
        )
        .unwrap();
        let got = unwrapped_text_box_bounds_with_plot(
            &tb_ov,
            tb_bounds,
            TextPlot {
                default_pen: DEFAULT_LINE_WIDTH_MM,
                overbar_ratio: -1.0,
            },
        )
        .unwrap()
        .unwrap();
        near_box(
            got,
            [51.0974, 50.9287, 53.3605, 53.5607],
            "text_box ~{AB} at -1.0",
        );

        // Library graphic text and directive flag honour default_pen.
        let lib_txt = parse_sexp(
            r#"(text "AB" (at 0 0 0) (effects (font (size 1.27 1.27)) (justify left)))"#,
        )
        .unwrap();
        let t = PinTransform {
            comp_x: 50.0,
            comp_y: 50.0,
            rotation_deg: 0.0,
            mirror_x: false,
            mirror_y: false,
        };
        near_box(
            library_text_bounds_with_pen(&lib_txt, t, 20.0 * 0.0254)
                .unwrap()
                .unwrap(),
            [50.171, 49.1422, 52.4842, 50.7297],
            "lib text 20 mil",
        );

        let dir_flag = parse_sexp(
            r#"(netclass_flag "" (length 2.54) (shape round) (at 50 50 0) (effects (font (size 1.27 1.27)) (justify left)))"#,
        )
        .unwrap();
        let flag = directive_flag_with_pen(&dir_flag, 12.0 * 0.0254).unwrap();
        assert!((flag.stroke_radius - 0.1524).abs() < 1e-9);
    }

    #[test]
    fn sheet_file_field_bounds_enclose_all_observed_kicad_10_0_9_locales() {
        let fixture =
            include_str!("../../copperpour-core/tests/fixtures/rigid_block_move_kicad10.kicad_sch");
        let sheet_file_node = |source: &str| {
            let tree = parse_sexp(source).unwrap();
            let sheet = tree.find("sheet").unwrap();
            sheet
                .find_all("property")
                .into_iter()
                .find(|p| {
                    matches!(
                        p.get(1).and_then(SexpNode::as_str),
                        Some("Sheetfile" | "Sheet file")
                    )
                })
                .unwrap()
                .clone()
        };
        let contains = |outer: SymbolBounds, inner: [f64; 4]| {
            outer.min_x <= inner[0] + 0.005
                && outer.min_y <= inner[1] + 0.005
                && outer.max_x >= inner[2] - 0.005
                && outer.max_y >= inner[3] - 0.005
        };
        let inside = |inner: SymbolBounds, outer: [f64; 4]| {
            inner.min_x >= outer[0] - 0.005
                && inner.min_y >= outer[1] - 0.005
                && inner.max_x <= outer[2] + 0.005
                && inner.max_y <= outer[3] + 0.005
        };
        let near4 = |a: SymbolBounds, b: [f64; 4]| {
            (a.min_x - b[0]).abs() < 0.005
                && (a.min_y - b[1]).abs() < 0.005
                && (a.max_x - b[2]).abs() < 0.005
                && (a.max_y - b[3]).abs() < 0.005
        };

        // Full filename at default (121.92, 114.935, 0), left top.
        let full = sheet_file_field_bounds(&sheet_file_node(fixture), TextPlot::default())
            .unwrap()
            .unwrap();
        assert!(!full.exact);
        let guaranteed = full.guaranteed.unwrap();
        for (lang, plotted) in [
            ("ko", [122.1859, 114.9112, 163.4617, 116.757]),
            ("da", [122.2463, 114.9112, 165.8203, 116.757]),
            ("en", [122.2463, 114.9112, 166.9089, 116.757]),
            ("de", [122.2463, 114.9112, 168.2998, 116.757]),
            ("fi", [122.0649, 114.9112, 171.3235, 116.757]),
            ("ro", [122.2463, 114.9112, 168.6628, 116.8779]),
            ("zh_CN", [122.0649, 114.7298, 167.2113, 116.757]),
            ("ta", [122.2463, 114.9112, 172.1701, 116.757]),
        ] {
            assert!(
                contains(full.possible, plotted),
                "{lang}: {:?} vs {plotted:?}",
                full.possible
            );
            assert!(
                inside(guaranteed, plotted),
                "{lang}: {guaranteed:?} vs {plotted:?}"
            );
        }

        // Empty filename still draws the localized prefix; guaranteed is None.
        let empty_src = fixture.replace("rigid_block_move_child_kicad10.kicad_sch", "");
        let empty = sheet_file_field_bounds(&sheet_file_node(&empty_src), TextPlot::default())
            .unwrap()
            .unwrap();
        assert!(!empty.exact);
        assert!(empty.guaranteed.is_none());
        // Verify exact 12.0 em outer travel on empty value (origin 121.92 + 0.1524/1.52 + 12.0*1.27 + 0.0762).
        assert!((empty.possible.max_x - 137.3365).abs() < 0.005, "{empty:?}");
        for (lang, plotted) in [
            ("en", [122.2463, 114.9112, 125.9064, 116.3336]),
            ("de", [122.2463, 114.9112, 127.2973, 116.3336]),
            ("ro", [122.2463, 114.9112, 127.6603, 116.8779]),
            ("ta", [122.2463, 114.9112, 131.1676, 116.3336]),
        ] {
            assert!(
                contains(empty.possible, plotted),
                "empty {lang}: {:?} vs {plotted:?}",
                empty.possible
            );
        }

        // Under Start justify, "I" (v_first = v_last = 5/21) clamps guaranteed to one stroke width.
        let narrow_src = fixture.replace("rigid_block_move_child_kicad10.kicad_sch", "I");
        let narrow = sheet_file_field_bounds(&sheet_file_node(&narrow_src), TextPlot::default())
            .unwrap()
            .unwrap();
        let g = narrow.guaranteed.unwrap();
        assert!(
            (g.max_x - g.min_x - DEFAULT_LINE_WIDTH_MM).abs() < 0.001,
            "{g:?}"
        );

        // show_name yes draws "Sheetfile: <name>" verbatim in every language, including KiCad 6 "Sheet file".
        let shown_src = fixture.replace(
            "(property \"Sheetfile\" \"rigid_block_move_child_kicad10.kicad_sch\"\n\t\t\t(at 121.92 114.935 0)\n\t\t\t(show_name no)",
            "(property \"Sheetfile\" \"rigid_block_move_child_kicad10.kicad_sch\"\n\t\t\t(at 121.92 114.935 0)\n\t\t\t(show_name yes)",
        );
        let k6_shown_src = shown_src.replace("(property \"Sheetfile\"", "(property \"Sheet file\"");
        for src in [&shown_src, &k6_shown_src] {
            let b = sheet_file_field_bounds(&sheet_file_node(src), TextPlot::default())
                .unwrap()
                .unwrap();
            assert!(b.exact);
            assert_eq!(b.guaranteed, Some(b.possible));
            assert!(
                near4(b.possible, [122.1859, 114.9112, 171.8074, 116.757]),
                "{b:?}"
            );
        }

        // Hidden returns Ok(None).
        let hidden_src = fixture.replace(
            "(show_name no)\n\t\t\t(do_not_autoplace no)\n\t\t\t(effects",
            "(show_name no)\n\t\t\t(hide yes)\n\t\t\t(do_not_autoplace no)\n\t\t\t(effects",
        );
        assert_eq!(
            sheet_file_field_bounds(&sheet_file_node(&hidden_src), TextPlot::default()),
            Ok(None)
        );

        // Justifications right/center and vertical 90° against KiCad 10.0.9 "child.kicad_sch" plots.
        let child_src = fixture.replace(
            "rigid_block_move_child_kicad10.kicad_sch",
            "child.kicad_sch",
        );
        for (angle, justify, samples) in [
            (
                0,
                "right top",
                [
                    [102.5121, 114.9112, 121.5936, 116.4546],
                    [101.1212, 114.9112, 121.5936, 116.4546],
                    [97.9161, 114.9112, 121.5936, 116.4546],
                ],
            ),
            (
                0,
                "top",
                [
                    [112.3792, 114.9112, 131.4607, 116.4546],
                    [111.6838, 114.9112, 132.1562, 116.4546],
                    [109.9905, 114.9112, 133.668, 116.4546],
                ],
            ),
            (
                90,
                "left top",
                [
                    [121.8962, 95.5271, 123.4396, 114.6086],
                    [121.8962, 94.1362, 123.4396, 114.6086],
                    [121.8962, 91.1125, 123.4396, 114.79],
                ],
            ),
        ] {
            let src = child_src
                .replace(
                    "(at 121.92 114.935 0)",
                    &format!("(at 121.92 114.935 {angle})"),
                )
                .replace("(justify left top)", &format!("(justify {justify})"));
            let b = sheet_file_field_bounds(&sheet_file_node(&src), TextPlot::default())
                .unwrap()
                .unwrap();
            let g = b.guaranteed.unwrap();
            for plotted in samples {
                assert!(
                    contains(b.possible, plotted),
                    "{angle} {justify}: {:?} vs {plotted:?}",
                    b.possible
                );
                assert!(
                    inside(g, plotted),
                    "{angle} {justify}: {g:?} vs {plotted:?}"
                );
            }
        }

        // The project's text pen and overbar offset ratio apply to the localized field.
        for (value, mils, overbar_ratio, samples) in [
            (
                "rigid_block_move_child_kicad10.kicad_sch",
                12.0,
                1.23,
                [
                    ("ko", [122.21, 114.8271, 163.6382, 116.8253]),
                    ("en", [122.2704, 114.8271, 167.0854, 116.8253]),
                    ("de", [122.2704, 114.8271, 168.4763, 116.8253]),
                    ("fi", [122.089, 114.8271, 171.5, 116.8253]),
                    ("ro", [122.2704, 114.8271, 168.8393, 116.9462]),
                    ("zh_CN", [122.089, 114.6457, 167.3878, 116.8253]),
                    ("ta", [122.2704, 114.8271, 172.3466, 116.8253]),
                ],
            ),
            (
                "rigid_block_move_child_kicad10.kicad_sch",
                20.0,
                1.23,
                [
                    ("ko", [122.212, 114.8201, 163.6529, 116.831]),
                    ("en", [122.2724, 114.8201, 167.1001, 116.831]),
                    ("de", [122.2724, 114.8201, 168.4909, 116.831]),
                    ("fi", [122.091, 114.8201, 171.5146, 116.831]),
                    ("ro", [122.2724, 114.8201, 168.8539, 116.9518]),
                    ("zh_CN", [122.091, 114.6386, 167.4024, 116.831]),
                    ("ta", [122.2724, 114.8201, 172.3612, 116.831]),
                ],
            ),
            (
                "~{child}.kicad_sch",
                6.0,
                2.0,
                [
                    ("ko", [122.1859, 113.5808, 137.8806, 116.4546]),
                    ("en", [122.2463, 113.5808, 141.3278, 116.4546]),
                    ("de", [122.2463, 113.5808, 142.7187, 116.4546]),
                    ("fi", [122.0649, 113.5808, 145.7424, 116.4546]),
                    ("ro", [122.2463, 113.5808, 143.0817, 116.8779]),
                    ("zh_CN", [122.0649, 113.5808, 141.6302, 116.4546]),
                    ("ta", [122.2463, 113.5808, 146.589, 116.4546]),
                ],
            ),
            (
                "~{child}.kicad_sch",
                12.0,
                -1.0,
                [
                    ("ko", [122.21, 114.8271, 138.0571, 117.6115]),
                    ("en", [122.2704, 114.8271, 141.5043, 117.6115]),
                    ("de", [122.2704, 114.8271, 142.8952, 117.6115]),
                    ("fi", [122.089, 114.8271, 145.9189, 117.6115]),
                    ("ro", [122.2704, 114.8271, 143.2582, 117.6115]),
                    ("zh_CN", [122.089, 114.6457, 141.8067, 117.6115]),
                    ("ta", [122.2704, 114.8271, 146.7655, 117.6115]),
                ],
            ),
        ] {
            let src = fixture.replace("rigid_block_move_child_kicad10.kicad_sch", value);
            let plot = TextPlot {
                default_pen: mils * 0.0254,
                overbar_ratio,
            };
            let b = sheet_file_field_bounds(&sheet_file_node(&src), plot)
                .unwrap()
                .unwrap();
            let g = b.guaranteed.unwrap();
            for (lang, plotted) in samples {
                let ctx = format!("{value} {mils} mil {overbar_ratio} {lang}: {plotted:?}");
                assert!(contains(b.possible, plotted), "{ctx} vs {:?}", b.possible);
                assert!(inside(g, plotted), "{ctx} vs {g:?}");
            }
            // Korean's prefix stays within the filename's height, so its plot is the filename's.
            let plotted = samples[0].1;
            assert!((g.min_y - plotted[1]).abs() < 0.005, "{g:?} vs {plotted:?}");
            assert!((g.max_y - plotted[3]).abs() < 0.005, "{g:?} vs {plotted:?}");
        }

        // Unsupported style / text variable are rejected.
        let italic_src = fixture.replace(
            "(size 1.27 1.27)\n\t\t\t\t)\n\t\t\t\t(justify left top)",
            "(size 1.27 1.27)\n\t\t\t\t\t(italic yes)\n\t\t\t\t)\n\t\t\t\t(justify left top)",
        );
        assert_eq!(
            sheet_file_field_bounds(&sheet_file_node(&italic_src), TextPlot::default()),
            Err("unsupported_text_style")
        );
        let var_src = fixture.replace(
            "rigid_block_move_child_kicad10.kicad_sch",
            "${NAME}.kicad_sch",
        );
        assert_eq!(
            sheet_file_field_bounds(&sheet_file_node(&var_src), TextPlot::default()),
            Err("unresolved_text_variable")
        );
    }
}
