//! A placed field's text style (#919): size, justification, bold and italic,
//! written into its `(effects …)` as KiCad 10.0.9 writes them
//! (`EDA_TEXT::Format`, `common/eda_text.cpp`):
//!
//! ```text
//! (effects (font [face] (size H W) [line_spacing] [thickness] [(bold yes)] [(italic yes)] [color])
//!          [(justify [left|right] [top|bottom] [mirror])] [href] …)
//! ```
//!
//! `(size …)` is always written; `bold` and `italic` only when set; `justify`
//! only when an axis is not centred or the text is mirrored. Everything else
//! the block holds is kept as it is.

use copperpour_sexp::SexpNode;

/// The parts of a style a caller may set; `None` leaves the file's value.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct FieldStyle {
    pub(crate) size: Option<f64>,
    pub(crate) width: Option<f64>,
    pub(crate) horizontal: Option<&'static str>,
    pub(crate) vertical: Option<&'static str>,
    pub(crate) bold: Option<bool>,
    pub(crate) italic: Option<bool>,
}

impl FieldStyle {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A style as a file holds it, for the readback.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObservedStyle {
    pub(crate) height: f64,
    pub(crate) width: f64,
    pub(crate) horizontal: &'static str,
    pub(crate) vertical: &'static str,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
}

/// KiCad's 50 mil default, what a field without `(size …)` is drawn at.
const DEFAULT_SIZE: f64 = 1.27;

/// A `(bold yes)`-style flag, the bare atom older files write, or absent.
fn flag(node: &SexpNode, name: &str) -> bool {
    node.children()
        .unwrap_or(&[])
        .iter()
        .any(|child| match child {
            SexpNode::Atom(atom) => atom == name,
            SexpNode::List(_) => {
                child.head() == Some(name)
                    && child.get(1).and_then(SexpNode::as_str).unwrap_or("yes") == "yes"
            }
            SexpNode::Str(_) => false,
        })
}

/// Read the style of an `(effects …)` node, or KiCad's defaults without one.
pub(crate) fn observe(effects: Option<&SexpNode>) -> ObservedStyle {
    let font = effects.and_then(|e| e.find("font"));
    let size = font.and_then(|f| f.find("size"));
    let height = size.and_then(|s| s.get_f64(1)).unwrap_or(DEFAULT_SIZE);
    let width = size.and_then(|s| s.get_f64(2)).unwrap_or(height);
    let justify = effects.and_then(|e| e.find("justify"));
    let token = |t: &str| {
        justify.is_some_and(|j| {
            j.children()
                .unwrap_or(&[])
                .iter()
                .any(|c| c.as_str() == Some(t))
        })
    };
    ObservedStyle {
        height,
        width,
        horizontal: if token("left") {
            "left"
        } else if token("right") {
            "right"
        } else {
            "center"
        },
        vertical: if token("top") {
            "top"
        } else if token("bottom") {
            "bottom"
        } else {
            "center"
        },
        bold: font.is_some_and(|f| flag(f, "bold")),
        italic: font.is_some_and(|f| flag(f, "italic")),
    }
}

/// The `(effects …)` text `effects` becomes with `style` applied, compact; the
/// caller lays it out. `effects` is the block's source text, or `None` when
/// the field has none.
pub(crate) fn restyle(effects: Option<&str>, style: &FieldStyle) -> Result<String, String> {
    let tree = match effects {
        Some(text) => Some(copperpour_sexp::parse_sexp(text).map_err(|e| e.to_string())?),
        None => None,
    };
    let current = observe(tree.as_ref());
    let raw = |node: &SexpNode| compact(node);
    let children: &[SexpNode] = tree
        .as_ref()
        .and_then(|t| t.children())
        .map(|c| &c[1..])
        .unwrap_or(&[]);
    let font = children.iter().find(|c| c.head() == Some("font"));
    let font_children: &[SexpNode] = font
        .and_then(|f| f.children())
        .map(|c| &c[1..])
        .unwrap_or(&[]);
    let font_child = |tag: &str| {
        font_children
            .iter()
            .find(|c| c.head() == Some(tag))
            .map(raw)
    };

    let height = style.size.unwrap_or(current.height);
    let width = style
        .width
        .or(style.size.map(|_| height))
        .unwrap_or(current.width);
    let bold = style.bold.unwrap_or(current.bold);
    let italic = style.italic.unwrap_or(current.italic);
    let mut font_text = String::from("(font");
    if let Some(face) = font_child("face") {
        font_text.push(' ');
        font_text.push_str(&face);
    }
    font_text.push_str(&format!(" (size {} {})", cse_fmt(height), cse_fmt(width)));
    for tag in ["line_spacing", "thickness"] {
        if let Some(part) = font_child(tag) {
            font_text.push(' ');
            font_text.push_str(&part);
        }
    }
    if bold {
        font_text.push_str(" (bold yes)");
    }
    if italic {
        font_text.push_str(" (italic yes)");
    }
    if let Some(color) = font_child("color") {
        font_text.push(' ');
        font_text.push_str(&color);
    }
    // Anything else the font held, kept after KiCad's own tokens.
    for child in font_children {
        let known = matches!(
            child.head(),
            Some("face" | "size" | "line_spacing" | "thickness" | "bold" | "italic" | "color")
        ) || matches!(child, SexpNode::Atom(a) if a == "bold" || a == "italic");
        if !known {
            font_text.push(' ');
            font_text.push_str(&raw(child));
        }
    }
    font_text.push(')');

    let horizontal = style.horizontal.unwrap_or(current.horizontal);
    let vertical = style.vertical.unwrap_or(current.vertical);
    let mirror = children
        .iter()
        .find(|c| c.head() == Some("justify"))
        .is_some_and(|j| {
            j.children()
                .unwrap_or(&[])
                .iter()
                .any(|c| c.as_str() == Some("mirror"))
        });
    let mut justify = Vec::new();
    if horizontal != "center" {
        justify.push(horizontal);
    }
    if vertical != "center" {
        justify.push(vertical);
    }
    if mirror {
        justify.push("mirror");
    }

    let mut text = format!("(effects {font_text}");
    if !justify.is_empty() {
        text.push_str(&format!(" (justify {})", justify.join(" ")));
    }
    for child in children {
        if !matches!(child.head(), Some("font" | "justify")) {
            text.push(' ');
            text.push_str(&raw(child));
        }
    }
    text.push(')');
    Ok(text)
}

/// A node printed on one line, strings quoted as KiCad's `Quotew` quotes them.
fn compact(node: &SexpNode) -> String {
    match node {
        SexpNode::Atom(atom) => atom.clone(),
        SexpNode::Str(text) => {
            let mut quoted = String::from("\"");
            for ch in text.chars() {
                match ch {
                    '\\' => quoted.push_str("\\\\"),
                    '"' => quoted.push_str("\\\""),
                    '\n' => quoted.push_str("\\n"),
                    '\r' => quoted.push_str("\\r"),
                    other => quoted.push(other),
                }
            }
            quoted.push('"');
            quoted
        }
        SexpNode::List(children) => format!(
            "({})",
            children.iter().map(compact).collect::<Vec<_>>().join(" ")
        ),
    }
}

fn cse_fmt(value: f64) -> String {
    copperpour_schematic_editor::types::fmt_f64(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(f: impl FnOnce(&mut FieldStyle)) -> FieldStyle {
        let mut s = FieldStyle::default();
        f(&mut s);
        s
    }

    #[test]
    fn size_and_justification_are_written_in_kicads_order() {
        let out = restyle(
            Some("(effects (font (size 1.27 1.27)) (hide yes))"),
            &style(|s| {
                s.size = Some(1.016);
                s.horizontal = Some("left");
            }),
        )
        .unwrap();
        assert_eq!(
            out,
            "(effects (font (size 1.016 1.016)) (justify left) (hide yes))"
        );
    }

    #[test]
    fn bold_and_italic_follow_size_and_thickness_and_can_be_cleared() {
        let out = restyle(
            Some("(effects (font (size 2 1.5) (thickness 0.3)) (justify right bottom))"),
            &style(|s| {
                s.bold = Some(true);
                s.italic = Some(true);
            }),
        )
        .unwrap();
        assert_eq!(
            out,
            "(effects (font (size 2 1.5) (thickness 0.3) (bold yes) (italic yes)) (justify right bottom))"
        );
        let cleared = restyle(
            Some(&out),
            &style(|s| {
                s.bold = Some(false);
                s.horizontal = Some("center");
            }),
        )
        .unwrap();
        assert_eq!(
            cleared,
            "(effects (font (size 2 1.5) (thickness 0.3) (italic yes)) (justify bottom))"
        );
    }

    #[test]
    fn the_older_bare_flags_are_read_and_rewritten() {
        let before = "(effects (font (size 1.27 1.27) bold) hide)";
        let seen = observe(Some(&copperpour_sexp::parse_sexp(before).unwrap()));
        assert!(seen.bold);
        let out = restyle(Some(before), &style(|s| s.vertical = Some("top"))).unwrap();
        assert_eq!(
            out,
            "(effects (font (size 1.27 1.27) (bold yes)) (justify top) hide)"
        );
    }

    #[test]
    fn centred_unmirrored_text_writes_no_justify_and_a_mirror_is_kept() {
        let out = restyle(
            Some("(effects (font (size 1.27 1.27)) (justify left))"),
            &style(|s| s.horizontal = Some("center")),
        )
        .unwrap();
        assert_eq!(out, "(effects (font (size 1.27 1.27)))");
        let mirrored = restyle(
            Some("(effects (font (size 1.27 1.27)) (justify left mirror))"),
            &style(|s| s.horizontal = Some("right")),
        )
        .unwrap();
        assert_eq!(
            mirrored,
            "(effects (font (size 1.27 1.27)) (justify right mirror))"
        );
    }

    #[test]
    fn the_rest_of_the_block_is_kept_in_kicads_order() {
        // `face`, `line_spacing`, `color` and `href` as KiCad writes them, and
        // a token a newer KiCad might add, kept after KiCad's own.
        let out = restyle(
            Some(
                "(effects (font (face \"KiCad Font\") (size 1.27 1.27) (line_spacing 1.2) \
                 (color 255 0 0 1) (outline yes)) (href \"https://example.com\") (hide yes))",
            ),
            &style(|s| s.bold = Some(true)),
        )
        .unwrap();
        assert_eq!(
            out,
            "(effects (font (face \"KiCad Font\") (size 1.27 1.27) (line_spacing 1.2) \
             (bold yes) (color 255 0 0 1) (outline yes)) (href \"https://example.com\") (hide yes))"
        );
    }

    #[test]
    fn a_field_without_effects_gets_kicads_default_block() {
        assert_eq!(
            restyle(None, &style(|s| s.bold = Some(true))).unwrap(),
            "(effects (font (size 1.27 1.27) (bold yes)))"
        );
    }
}
