//! Reading the `(layers …)` stackup table of a `.kicad_pcb`.
//!
//! Layer entries are the one table in the board file that is *not* keyed by a
//! tag. Everything else is `(tag …)` and can be found with [`SexpNode::find_all`];
//! a layer is `(0 "F.Cu" signal)`, whose head is the ordinal itself. There is no
//! tag to match on, so the entries have to be read by shape: every list child of
//! the `(layers …)` node is a layer.
//!
//! ```
//! use copperpour_sexp::{parse_sexp, layers};
//! let board = parse_sexp(r#"(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (9 "F.Adhes" user)))"#).unwrap();
//! let stack = layers::layers(&board);
//! assert_eq!(stack.len(), 3);
//! assert_eq!(stack[0].name, "F.Cu");
//! assert_eq!(layers::copper(&stack).len(), 2);
//! ```

use crate::parser::SexpNode;
use std::collections::{BTreeSet, HashMap};

/// One entry of the board stackup.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// Ordinal as written in the file. Not an index: KiCad leaves gaps
    /// (`0 F.Cu`, `2 B.Cu`, `9 F.Adhes` …); [`kicad_id`] gives a name's.
    pub id: i32,
    /// Canonical name — `F.Cu`, `In1.Cu`, `Edge.Cuts`.
    pub name: String,
    /// `signal`, `power`, `mixed`, `jumper` or `user`.
    pub kind: String,
    /// Optional user-facing rename, e.g. `(0 "F.Cu" signal "Top Layer")`.
    pub user_name: Option<String>,
}

impl Layer {
    /// Copper is decided by the canonical name, not by `kind`. See
    /// [`is_copper_name`].
    pub fn is_copper(&self) -> bool {
        is_copper_name(&self.name)
    }
}

/// Is this canonical layer name a copper layer?
///
/// KiCad marks copper with four different kinds (`signal`, `power`, `mixed`,
/// `jumper`) and a board that uses `power` for a plane would be undercounted
/// by a kind allow-list. The `.Cu` suffix is the invariant — which is why this
/// takes a name: a layer read over KiCad's IPC API has no kind at all.
pub fn is_copper_name(name: &str) -> bool {
    name.ends_with(".Cu")
}

/// Read the stackup from a parsed board. Empty if there is no `(layers …)`.
pub fn layers(board: &SexpNode) -> Vec<Layer> {
    board.find("layers").map(table_layers).unwrap_or_default()
}

/// Default `(layers …)` entries KiCad 10 loads for a minimal new-project board
/// file that omits `(layers …)` (verified with `kicad-cli pcb upgrade --force`
/// on KiCad 10.0.8).
pub const KICAD_DEFAULT_LAYERS: &[(i32, &str, &str, Option<&str>)] = &[
    (0, "F.Cu", "signal", None),
    (2, "B.Cu", "signal", None),
    (9, "F.Adhes", "user", Some("F.Adhesive")),
    (11, "B.Adhes", "user", Some("B.Adhesive")),
    (13, "F.Paste", "user", None),
    (15, "B.Paste", "user", None),
    (5, "F.SilkS", "user", Some("F.Silkscreen")),
    (7, "B.SilkS", "user", Some("B.Silkscreen")),
    (1, "F.Mask", "user", None),
    (3, "B.Mask", "user", None),
    (17, "Dwgs.User", "user", Some("User.Drawings")),
    (19, "Cmts.User", "user", Some("User.Comments")),
    (21, "Eco1.User", "user", Some("User.Eco1")),
    (23, "Eco2.User", "user", Some("User.Eco2")),
    (25, "Edge.Cuts", "user", None),
    (27, "Margin", "user", None),
    (31, "F.CrtYd", "user", Some("F.Courtyard")),
    (29, "B.CrtYd", "user", Some("B.Courtyard")),
    (35, "F.Fab", "user", None),
    (33, "B.Fab", "user", None),
    (39, "User.1", "user", None),
    (41, "User.2", "user", None),
    (43, "User.3", "user", None),
    (45, "User.4", "user", None),
];

/// KiCad 10's default layer table for an empty new-project board.
pub fn default_layers() -> Vec<Layer> {
    KICAD_DEFAULT_LAYERS
        .iter()
        .map(|&(id, name, kind, user_name)| Layer {
            id,
            name: name.to_string(),
            kind: kind.to_string(),
            user_name: user_name.map(str::to_string),
        })
        .collect()
}

/// Format KiCad 10's default `(layers …)` block using `indent`, `unit`, and `newline`.
pub fn format_default_layers_block(indent: &str, unit: &str, newline: &str) -> String {
    let entry_indent = format!("{newline}{indent}{unit}");
    let mut out = String::from("(layers");
    for &(id, name, kind, user_name) in KICAD_DEFAULT_LAYERS {
        match user_name {
            Some(label) => {
                out += &format!("{entry_indent}({id} \"{name}\" {kind} \"{label}\")");
            }
            None => {
                out += &format!("{entry_indent}({id} \"{name}\" {kind})");
            }
        }
    }
    out += &format!("{newline}{indent})");
    out
}

/// Insert KiCad 10's default `(layers …)` block before the closing `)` of a
/// board file that omits `(layers …)`, preserving line endings.
pub fn insert_default_layers_block(content: &str) -> Option<String> {
    let close = content.rfind(')')?;
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let before_close = content[..close].trim_end();
    let block = format_default_layers_block("\t", "\t", newline);
    Some(format!(
        "{before_close}{newline}\t{block}{newline}){}",
        &content[close + 1..]
    ))
}

/// The entries of a parsed `(layers …)` table itself.
pub fn table_layers(node: &SexpNode) -> Vec<Layer> {
    node.children()
        .unwrap_or(&[])
        .iter()
        // Skips the head atom (`layers`), which is a child like any other, and
        // any stray atom: a layer is always a list.
        .filter(|child| child.children().is_some())
        .filter_map(layer_from)
        .collect()
}

/// Copper layers only, in file order — the "how many layers is this board"
/// answer, and what a fab house quotes on.
pub fn copper(stack: &[Layer]) -> Vec<&Layer> {
    stack.iter().filter(|l| l.is_copper()).collect()
}

/// How many copper layers a parsed board declares — the number a fab house
/// quotes on.
///
/// This is the one place that answer is computed, so `get_board_info`,
/// `validate_for_manufacturing` and `estimate_cost` cannot disagree (#461:
/// the manufacturing tools counted the substring `signal)` in the file text,
/// which misses every `power`, `mixed` and `jumper` copper layer and quoted a
/// six-layer board as two-layer). A board with no `(layers …)` table has zero
/// copper layers; callers decide what that means, never this function.
pub fn copper_layer_count(board: &SexpNode) -> usize {
    copper(&layers(board)).len()
}

/// The fixed layer names, i.e. every `BoardLayer` variant that is neither
/// `In<n>.Cu` nor `User.<n>` nor a sentinel.
const FIXED_NAMES: &[&str] = &[
    "F.Cu",
    "B.Cu",
    "B.Adhes",
    "F.Adhes",
    "B.Paste",
    "F.Paste",
    "B.SilkS",
    "F.SilkS",
    "B.Mask",
    "F.Mask",
    "Dwgs.User",
    "Cmts.User",
    "Eco1.User",
    "Eco2.User",
    "Edge.Cuts",
    "Margin",
    "B.CrtYd",
    "F.CrtYd",
    "B.Fab",
    "F.Fab",
    "Rescue",
];

/// Highest `In<n>.Cu` / `User.<n>` KiCad defines (`BL_In30_Cu`, `BL_User_45`).
const MAX_INNER_COPPER: u32 = 30;
const MAX_USER: u32 = 45;

/// Is this a layer name KiCad will accept in a board file?
///
/// KiCad does not take arbitrary layer names: the set is closed, and it is the
/// `BoardLayer` enum of the official API protos
/// (`copperpour-ipc/proto/board/board_types.proto`), whose variant names map onto
/// file names by dropping the `BL_` prefix and turning the remaining `_` into a
/// `.` — `BL_F_Cu` → `F.Cu`, `BL_User_1` → `User.1`.
///
/// A board carrying a name outside that set is **rejected outright** by KiCad —
/// it does not degrade, the file simply will not open. `layers_canonical_names`
/// in copperpour-core keeps this in step with the enum.
pub fn is_canonical_name(name: &str) -> bool {
    if FIXED_NAMES.contains(&name) {
        return true;
    }
    if inner_copper_index(name).is_some() {
        return true;
    }
    if let Some(n) = name.strip_prefix("User.") {
        // KiCad's number starts 1-9: `parse` would also take a `+` or a `0`.
        return matches!(n.parse::<u32>(), Ok(n) if (1..=MAX_USER).contains(&n))
            && n.starts_with(|c: char| matches!(c, '1'..='9'));
    }
    false
}

/// The id KiCad 10 gives a canonical layer name, its `PCB_LAYER_ID`
/// (`include/layer_ids.h`): copper takes the even ids, `F.Cu` 0, `B.Cu` 2 and
/// `In<n>.Cu` 2n + 2, the fixed technical layers the odd ids 1 to 37, and
/// `User.<n>` 2n + 37. `None` for a name [`is_canonical_name`] refuses.
pub fn kicad_id(name: &str) -> Option<i32> {
    if !is_canonical_name(name) {
        return None;
    }
    if let Some(n) = inner_copper_index(name) {
        return Some(2 * n as i32 + 2);
    }
    if let Some(n) = name.strip_prefix("User.") {
        return n.parse::<i32>().ok().map(|n| 2 * n + 37);
    }
    let id = match name {
        "F.Cu" => 0,
        "F.Mask" => 1,
        "B.Cu" => 2,
        "B.Mask" => 3,
        "F.SilkS" => 5,
        "B.SilkS" => 7,
        "F.Adhes" => 9,
        "B.Adhes" => 11,
        "F.Paste" => 13,
        "B.Paste" => 15,
        "Dwgs.User" => 17,
        "Cmts.User" => 19,
        "Eco1.User" => 21,
        "Eco2.User" => 23,
        "Edge.Cuts" => 25,
        "Margin" => 27,
        "B.CrtYd" => 29,
        "F.CrtYd" => 31,
        "B.Fab" => 33,
        "F.Fab" => 35,
        "Rescue" => 37,
        _ => return None,
    };
    Some(id)
}

/// Every name [`is_canonical_name`] accepts.
pub fn canonical_names() -> impl Iterator<Item = String> {
    FIXED_NAMES
        .iter()
        .map(|name| name.to_string())
        .chain((1..=MAX_INNER_COPPER).map(|n| format!("In{n}.Cu")))
        .chain((1..=MAX_USER).map(|n| format!("User.{n}")))
}

/// The canonical name of each layer in `table`. Before KiCad 6 a renamed
/// copper layer has only its new name there, and KiCad goes by the position
/// (`PCB_IO_KICAD_SEXPR_PARSER::parseLayers`): `F.Cu` first, `B.Cu` last.
pub fn table_canonical_names(table: &[Layer]) -> Vec<String> {
    let copper = table
        .iter()
        .take_while(|layer| {
            // `LAYER::ParseType`; any other type is not copper.
            matches!(
                layer.kind.as_str(),
                "signal" | "power" | "mixed" | "jumper" | "auxiliary" | "front" | "back"
            )
        })
        .count();
    table
        .iter()
        .enumerate()
        .map(|(index, layer)| match index {
            _ if index >= copper => layer.name.clone(),
            0 => "F.Cu".to_owned(),
            _ if index + 1 == copper => "B.Cu".to_owned(),
            _ if is_canonical_name(&layer.name) => layer.name.clone(),
            _ => format!("In{index}.Cu"),
        })
        .collect()
}

/// The name KiCad shows for each layer a board with this layer `table` can have,
/// as `(canonical, shown)` in [`kicad_id`] order. That is the board's own name for
/// a layer it has, else the one KiCad gives it (`BOARD::GetLayerName`).
pub fn shown_names(table: &[Layer]) -> Vec<(String, String)> {
    let canonical = table_canonical_names(table);
    let standard = default_layers()
        .into_iter()
        .filter_map(|layer| Some((layer.name, layer.user_name?)))
        .collect::<HashMap<_, _>>();
    let own = table
        .iter()
        .zip(&canonical)
        .filter_map(|(layer, canonical)| {
            // Before KiCad 6 the table has the new name in place of the canonical one.
            let renamed = (layer.name != *canonical).then_some(&layer.name);
            let name = renamed.or(layer.user_name.as_ref())?;
            (!name.is_empty()).then_some((canonical, name))
        })
        .collect::<HashMap<_, _>>();
    // Boards from KiCad 3 can have translated names, which are kept as they are.
    let translated = canonical.iter().filter(|name| !is_canonical_name(name));
    let mut layers = canonical_names()
        .chain(translated.cloned())
        .collect::<Vec<_>>();
    layers.sort_by_key(|name| kicad_id(name));
    layers
        .into_iter()
        .map(|name| {
            let shown = own
                .get(&name)
                .copied()
                .or(standard.get(&name))
                .unwrap_or(&name)
                .clone();
            (name, shown)
        })
        .collect()
}

/// What KiCad appends to the board's name in the file name of a layer's plot
/// (`PCB_PLOTTER::BuildPlotFileName`), by the name it shows for the layer.
pub fn plot_suffix(shown: &str) -> String {
    shown.trim().replace(
        ['*', '?', '\\', '/', ':', '"', '<', '>', '|', '%', '.'],
        "_",
    )
}

/// The copper stack a footprint flips through: `F.Cu`, `In1.Cu`..`In<N-2>.Cu`
/// and `B.Cu`, which is the only shape KiCad gives a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopperStack {
    count: u32,
}

impl CopperStack {
    /// The stack of a board with `count` copper layers: even, 2 to 32, as
    /// KiCad allows.
    pub fn new(count: u32) -> Result<Self, FlipLayerError> {
        if !count.is_multiple_of(2) || !(2..=MAX_INNER_COPPER + 2).contains(&count) {
            return Err(FlipLayerError::IrregularStack(format!(
                "{count} copper layers"
            )));
        }
        Ok(Self { count })
    }

    /// Build the stack from a board's layer names; non-copper names are
    /// ignored. Any other copper set is refused, since mirroring through it
    /// would be a guess.
    pub fn from_layer_names<'a>(
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, FlipLayerError> {
        let copper = names
            .into_iter()
            .filter(|name| is_copper_name(name))
            .collect::<BTreeSet<_>>();
        let count = copper.len() as u32;
        let regular = copper.iter().all(|name| {
            matches!(*name, "F.Cu" | "B.Cu")
                || inner_copper_index(name).is_some_and(|k| k + 1 < count)
        });
        if !regular || !copper.contains("F.Cu") || !copper.contains("B.Cu") {
            let names = copper.into_iter().collect::<Vec<_>>().join(", ");
            return Err(FlipLayerError::IrregularStack(format!(
                "copper layers [{names}]"
            )));
        }
        Self::new(count)
    }

    /// How many copper layers the board has.
    pub fn count(self) -> u32 {
        self.count
    }

    /// Return the index of an explicit inner copper layer, or `None` for other layers.
    /// Refuse inner copper layers that are not on this stack.
    pub fn checked_inner_copper_index(self, layer: &str) -> Result<Option<u32>, FlipLayerError> {
        if !layer.starts_with("In") || !layer.ends_with(".Cu") {
            return Ok(None);
        }
        match inner_copper_index(layer) {
            Some(k) if k + 1 < self.count => Ok(Some(k)),
            _ => Err(FlipLayerError::InnerLayerNotOnBoard {
                layer: layer.to_string(),
                copper_layers: self.count,
            }),
        }
    }
}

/// Why a layer cannot be used on this stack or flipped to the other side.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlipLayerError {
    #[error("unsupported side-specific layer '{0}'")]
    UnsupportedSideLayer(String),
    #[error("layer '{layer}' is not on this {copper_layers}-copper-layer board")]
    InnerLayerNotOnBoard { layer: String, copper_layers: u32 },
    #[error("{0} are not F.Cu, In1.Cu..In<N-2>.Cu and B.Cu")]
    IrregularStack(String),
}

/// The layer an item moves to when its footprint changes sides, as KiCad's
/// `FlipLayer` computes it: front and back pairs swap, and on N copper layers
/// `In<k>.Cu` mirrors to `In<N-1-k>.Cu`. Wildcards and layers with no side
/// stay where they are.
///
/// Where KiCad clamps an inner layer the board lacks to `In1.Cu`, or leaves it
/// in place on two layers, this refuses.
pub fn flip_layer(layer: &str, stack: CopperStack) -> Result<String, FlipLayerError> {
    let flipped = match layer {
        "F.Cu" => "B.Cu",
        "B.Cu" => "F.Cu",
        "F.Adhes" => "B.Adhes",
        "B.Adhes" => "F.Adhes",
        "F.Paste" => "B.Paste",
        "B.Paste" => "F.Paste",
        "F.SilkS" | "F.Silkscreen" => "B.SilkS",
        "B.SilkS" | "B.Silkscreen" => "F.SilkS",
        "F.Mask" => "B.Mask",
        "B.Mask" => "F.Mask",
        "F.CrtYd" | "F.Courtyard" => "B.CrtYd",
        "B.CrtYd" | "B.Courtyard" => "F.CrtYd",
        "F.Fab" => "B.Fab",
        "B.Fab" => "F.Fab",
        other if other.starts_with("F.") || other.starts_with("B.") => {
            return Err(FlipLayerError::UnsupportedSideLayer(other.to_string()));
        }
        other => {
            if let Some(k) = stack.checked_inner_copper_index(other)? {
                return Ok(format!("In{}.Cu", stack.count - 1 - k));
            }
            other
        }
    };
    Ok(flipped.to_string())
}

/// `k` for a canonical `In<k>.Cu`.
fn inner_copper_index(name: &str) -> Option<u32> {
    let n = name.strip_prefix("In")?.strip_suffix(".Cu")?;
    let k = n.parse::<u32>().ok()?;
    // KiCad's number starts 1-9: `parse` would also take a `+` or a `0`.
    ((1..=MAX_INNER_COPPER).contains(&k) && n.starts_with(|c: char| matches!(c, '1'..='9')))
        .then_some(k)
}

fn layer_from(node: &SexpNode) -> Option<Layer> {
    // `(0 "F.Cu" signal "Top Layer")` — the ordinal is child 0, being the head
    // of the list, so every field sits one place earlier than in a tagged node.
    let id = node.get_f64(0)? as i32;
    let name = node.get(1)?.as_str()?.to_string();
    let kind = node
        .get(2)
        .and_then(|n| n.as_str())
        .unwrap_or("user")
        .to_string();
    // KiCad takes only a quoted name here; a bare `hide` is the visibility flag
    // of older boards (`PCB_IO_KICAD_SEXPR_PARSER::parseLayer`).
    let user_name = match node.get(3) {
        Some(SexpNode::Str(name)) => Some(name.to_string()),
        _ => None,
    };
    Some(Layer {
        id,
        name,
        kind,
        user_name,
    })
}

/// A graphic's own layer, and whether it opens the solder mask over it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphicLayer {
    /// The layer KiCad keeps the graphic on.
    pub layer: String,
    /// Outer copper whose "Solder mask" is on (#1187).
    pub solder_mask: bool,
}

/// The layer of a footprint or board graphic. KiCad writes a copper graphic
/// whose "Solder mask" is on as `(layers "F.Cu" "F.Mask")` (`format( const
/// PCB_SHAPE* )` in `pcb_io_kicad_sexpr.cpp`, when `PCB_SHAPE::GetLayerSet` has
/// more than one layer) and reads it back as the copper layer plus that flag
/// (`PCB_SHAPE::SetLayerSet`, `pcbnew/pcb_shape.cpp`), on F.Cu and B.Cu only
/// (#1187). Any other layer list is refused by name, and so is a graphic with
/// both clauses: KiCad takes the mask from `layers` whatever `layer` says. A
/// repeated clause is refused too: KiCad's parser applies each in turn, so
/// the last one wins (`PCB_IO_KICAD_SEXPR_PARSER::parsePCB_SHAPE`), where a
/// first-match read would take the first. The error is a sentence about the
/// graphic, for the caller to place.
pub fn graphic_layer(node: &SexpNode) -> Result<GraphicLayer, String> {
    if node.find("layer").is_some() && node.find("layers").is_some() {
        return Err("graphic has both a layer and a layers clause".to_string());
    }
    for clause in ["layer", "layers"] {
        if node.find_all(clause).len() > 1 {
            return Err(format!("graphic repeats its {clause} clause"));
        }
    }
    if let Some(layer) = node.find_str("layer") {
        return Ok(GraphicLayer {
            layer: layer.to_string(),
            solder_mask: false,
        });
    }
    let layers = node
        .find("layers")
        .ok_or_else(|| "graphic layer is missing".to_string())?;
    let names = layers
        .children()
        .unwrap_or_default()
        .iter()
        .skip(1)
        .map(|name| name.as_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "graphic layers must be layer names".to_string())?;
    let copper = match names.as_slice() {
        ["F.Cu", "F.Mask"] | ["F.Mask", "F.Cu"] => "F.Cu",
        ["B.Cu", "B.Mask"] | ["B.Mask", "B.Cu"] => "B.Cu",
        _ => {
            return Err(format!(
                "graphic layers ({}) are not an outer copper layer with its solder mask",
                names
                    .iter()
                    .map(|name| format!("\"{name}\""))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
    };
    Ok(GraphicLayer {
        layer: copper.to_string(),
        solder_mask: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_sexp;

    fn board(inner: &str) -> SexpNode {
        parse_sexp(&format!("(kicad_pcb (layers {inner}))")).unwrap()
    }

    #[test]
    fn reads_id_name_and_kind() {
        let stack = layers(&board(r#"(0 "F.Cu" signal)"#));
        assert_eq!(
            stack,
            vec![Layer {
                id: 0,
                name: "F.Cu".into(),
                kind: "signal".into(),
                user_name: None
            }]
        );
    }

    #[test]
    fn the_hide_flag_is_not_a_user_name() {
        let board =
            parse_sexp(r#"(kicad_pcb (layers (0 F.Cu signal hide) (31 B.Cu signal "hide")))"#)
                .unwrap();
        let stack = layers(&board);
        assert_eq!(stack[0].user_name, None);
        assert_eq!(stack[1].user_name.as_deref(), Some("hide"));
    }

    #[test]
    fn reads_the_optional_user_name() {
        let stack = layers(&board(r#"(0 "F.Cu" signal "Top Layer")"#));
        assert_eq!(stack[0].user_name.as_deref(), Some("Top Layer"));
    }

    #[test]
    fn the_head_atom_is_not_a_layer() {
        // `(layers …)` yields `layers` itself as a child; counting children
        // blindly overcounts by exactly one.
        let stack = layers(&board(r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#));
        assert_eq!(stack.len(), 2);
    }

    #[test]
    fn ids_are_read_as_written_not_as_positions() {
        // KiCad leaves gaps; a positional read would report 0,1,2.
        let stack = layers(&board(
            r#"(0 "F.Cu" signal) (2 "B.Cu" signal) (9 "F.Adhes" user)"#,
        ));
        assert_eq!(
            stack.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![0, 2, 9]
        );
    }

    #[test]
    fn copper_is_by_name_not_by_kind() {
        // `power` and `mixed` are copper too; `user` never is, even on a layer
        // whose name merely contains "Cu".
        let stack = layers(&board(
            r#"(0 "F.Cu" signal) (1 "In1.Cu" power) (2 "In2.Cu" mixed) (3 "B.Cu" jumper) (9 "F.Adhes" user) (60 "Cu.Marks" user)"#,
        ));
        assert_eq!(
            copper(&stack).iter().map(|l| &l.name).collect::<Vec<_>>(),
            vec!["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
        );
    }

    #[test]
    fn a_board_without_a_layers_block_is_empty_not_a_panic() {
        assert!(layers(&parse_sexp("(kicad_pcb)").unwrap()).is_empty());
    }

    /// #461: the count a fab quotes on. Every copper kind counts, the user
    /// layers never do, and a board with no table is zero, not two.
    #[test]
    fn copper_layer_count_counts_every_copper_kind() {
        assert_eq!(
            copper_layer_count(&board(
                r#"(0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" signal) (8 "In3.Cu" mixed) (10 "In4.Cu" jumper) (2 "B.Cu" signal) (9 "F.Adhes" user) (25 "Edge.Cuts" user)"#,
            )),
            6
        );
        assert_eq!(
            copper_layer_count(&board(
                r#"(0 "F.Cu" signal "Top Layer") (2 "B.Cu" signal "Bottom")"#
            )),
            2
        );
        assert_eq!(copper_layer_count(&parse_sexp("(kicad_pcb)").unwrap()), 0);
    }

    #[test]
    fn a_malformed_entry_is_skipped_and_the_rest_survive() {
        let stack = layers(&board(r#"(0 "F.Cu" signal) (nonsense) (2 "B.Cu" signal)"#));
        assert_eq!(
            stack.iter().map(|l| &l.name).collect::<Vec<_>>(),
            vec!["F.Cu", "B.Cu"]
        );
    }

    #[test]
    fn canonical_names_are_accepted() {
        for name in [
            "F.Cu",
            "B.Cu",
            "In1.Cu",
            "In30.Cu",
            "Edge.Cuts",
            "Margin",
            "Rescue",
            "User.1",
            "User.45",
            "Dwgs.User",
            "F.CrtYd",
        ] {
            assert!(is_canonical_name(name), "{name} should be canonical");
        }
    }

    #[test]
    fn invented_names_are_rejected() {
        // The one that matters: a caller-supplied name KiCad has never heard of
        // produces a board that will not open at all.
        for name in [
            "TestLayer",
            "MyLayer",
            "",
            "f.cu",
            "F_Cu",
            "In0.Cu",
            "User.0",
        ] {
            assert!(!is_canonical_name(name), "{name} should not be canonical");
        }
    }

    #[test]
    fn a_signed_ordinal_is_rejected() {
        // `u32`'s parse takes a leading `+`; KiCad's names carry no sign.
        for name in ["User.+1", "In+1.Cu"] {
            assert!(!is_canonical_name(name), "{name} should not be canonical");
        }
        assert!(stack(4).checked_inner_copper_index("In+1.Cu").is_err());
    }

    #[test]
    fn canonical_names_lists_each_accepted_name_once() {
        let names: BTreeSet<String> = canonical_names().collect();
        assert_eq!(names.len(), canonical_names().count());
        assert_eq!(names.len(), FIXED_NAMES.len() + 30 + 45);
        assert!(names.iter().all(|name| is_canonical_name(name)));
    }

    #[test]
    fn out_of_range_and_padded_ordinals_are_rejected() {
        // KiCad stops at In30.Cu / User.45, and does not zero-pad.
        for name in ["In31.Cu", "User.46", "In01.Cu", "User.01", "In.Cu", "User."] {
            assert!(!is_canonical_name(name), "{name} should not be canonical");
        }
    }

    /// KiCad 10.0.8's `PCB_LAYER_ID` (`include/layer_ids.h`) for every fixed
    /// name and the ends of the numbered ranges.
    #[test]
    fn kicad_id_is_kicads_layer_id() {
        for (name, id) in [
            ("F.Cu", 0),
            ("F.Mask", 1),
            ("B.Cu", 2),
            ("B.Mask", 3),
            ("In1.Cu", 4),
            ("F.SilkS", 5),
            ("In2.Cu", 6),
            ("B.SilkS", 7),
            ("F.Adhes", 9),
            ("B.Adhes", 11),
            ("F.Paste", 13),
            ("B.Paste", 15),
            ("Dwgs.User", 17),
            ("Cmts.User", 19),
            ("Eco1.User", 21),
            ("In10.Cu", 22),
            ("Eco2.User", 23),
            ("Edge.Cuts", 25),
            ("Margin", 27),
            ("B.CrtYd", 29),
            ("F.CrtYd", 31),
            ("B.Fab", 33),
            ("F.Fab", 35),
            ("Rescue", 37),
            ("User.1", 39),
            ("User.2", 41),
            ("In30.Cu", 62),
            ("User.45", 127),
        ] {
            assert_eq!(kicad_id(name), Some(id), "{name}");
        }
        let ids: BTreeSet<i32> = canonical_names().filter_map(|n| kicad_id(&n)).collect();
        assert_eq!(ids.len(), canonical_names().count(), "one id per name");
        for name in ["TestLayer", "In31.Cu", "User.46", "User.01"] {
            assert_eq!(kicad_id(name), None, "{name}");
        }
    }

    /// The files kicad-cli 10.0.8 wrote for layers with these names.
    #[test]
    fn a_plot_is_looked_for_under_the_name_kicad_gives_its_file() {
        for (shown, suffix) in [
            ("F.Silkscreen", "F_Silkscreen"),
            (" a*b?c\\d/e:f<g>h|i%j.k ", "a_b_c_d_e_f_g_h_i_j_k"),
            ("Top & <b>", "Top & _b_"),
        ] {
            assert_eq!(plot_suffix(shown), suffix);
        }
    }

    fn stack(count: u32) -> CopperStack {
        CopperStack::new(count).unwrap()
    }

    /// #831: the in-range rows of KiCad 10.0.6's `pcbnew.FlipLayer(layer, N)`.
    #[test]
    fn inner_copper_mirrors_as_kicads_flip_layer() {
        for (count, rows) in [
            (2, &[("F.Cu", "B.Cu"), ("B.Cu", "F.Cu")][..]),
            (4, &[("In1.Cu", "In2.Cu"), ("In2.Cu", "In1.Cu")][..]),
            (
                6,
                &[
                    ("In1.Cu", "In4.Cu"),
                    ("In2.Cu", "In3.Cu"),
                    ("In4.Cu", "In1.Cu"),
                ][..],
            ),
            (
                8,
                &[
                    ("In1.Cu", "In6.Cu"),
                    ("In2.Cu", "In5.Cu"),
                    ("In3.Cu", "In4.Cu"),
                    ("In5.Cu", "In2.Cu"),
                    ("In6.Cu", "In1.Cu"),
                ][..],
            ),
            (
                32,
                &[
                    ("In1.Cu", "In30.Cu"),
                    ("In8.Cu", "In23.Cu"),
                    ("In30.Cu", "In1.Cu"),
                ][..],
            ),
        ] {
            for (from, to) in rows {
                assert_eq!(
                    flip_layer(from, stack(count)).unwrap(),
                    *to,
                    "{from} on {count}"
                );
            }
        }
    }

    #[test]
    fn sideless_layers_and_wildcards_stay_put() {
        for layer in [
            "*.Cu",
            "*.Mask",
            "*.Paste",
            "F&B.Cu",
            "Edge.Cuts",
            "User.3",
            "Dwgs.User",
        ] {
            assert_eq!(flip_layer(layer, stack(8)).unwrap(), layer);
        }
        assert_eq!(flip_layer("F.SilkS", stack(8)).unwrap(), "B.SilkS");
        assert_eq!(flip_layer("B.Courtyard", stack(8)).unwrap(), "F.CrtYd");
    }

    /// Where KiCad clamps to In1.Cu (or keeps the layer on two layers), the
    /// flip refuses.
    #[test]
    fn an_inner_layer_the_board_lacks_is_refused() {
        for (layer, count) in [("In5.Cu", 4), ("In1.Cu", 2), ("In7.Cu", 8), ("In0.Cu", 8)] {
            assert_eq!(
                flip_layer(layer, stack(count)),
                Err(FlipLayerError::InnerLayerNotOnBoard {
                    layer: layer.to_string(),
                    copper_layers: count,
                })
            );
        }
        assert!(matches!(
            flip_layer("F.Bogus", stack(2)),
            Err(FlipLayerError::UnsupportedSideLayer(_))
        ));
    }

    #[test]
    fn the_stack_is_read_from_the_board_layer_names() {
        let names = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu", "Edge.Cuts", "User.1"];
        assert_eq!(CopperStack::from_layer_names(names).unwrap().count(), 4);
        for names in [
            &[][..],
            &["F.Cu"][..],
            &["F.Cu", "In1.Cu", "B.Cu"][..],
            &["F.Cu", "In2.Cu", "In3.Cu", "B.Cu"][..],
            &["F.Cu", "In1.Cu", "In2.Cu", "In4.Cu", "B.Cu", "In01.Cu"][..],
        ] {
            assert!(matches!(
                CopperStack::from_layer_names(names.iter().copied()),
                Err(FlipLayerError::IrregularStack(_))
            ));
        }
        for count in [0, 3, 34] {
            assert!(CopperStack::new(count).is_err(), "{count}");
        }
    }

    #[test]
    fn tab_indentation_is_irrelevant_to_a_tree_read() {
        // The shape is what matters; KiCad 10 writes tabs, 9 writes spaces.
        let spaces = parse_sexp("(kicad_pcb\n  (layers\n    (0 \"F.Cu\" signal)\n  )\n)").unwrap();
        let tabs = parse_sexp("(kicad_pcb\n\t(layers\n\t\t(0 \"F.Cu\" signal)\n\t)\n)").unwrap();
        assert_eq!(layers(&spaces), layers(&tabs));
    }

    /// KiCad's parser applies each layer clause in turn, so a repeat would be
    /// read as its last one; the reader refuses it by name instead, and reads
    /// one clause as KiCad does.
    #[test]
    fn graphic_layer_reads_one_clause_and_refuses_a_repeat() {
        let read = |graphic: &str| graphic_layer(&parse_sexp(graphic).unwrap());
        let layer = |layer: &str, solder_mask| {
            Ok(GraphicLayer {
                layer: layer.to_string(),
                solder_mask,
            })
        };
        assert_eq!(
            read(r#"(fp_line (layer "F.SilkS"))"#),
            layer("F.SilkS", false)
        );
        assert_eq!(
            read(r#"(fp_poly (layers "B.Mask" "B.Cu"))"#),
            layer("B.Cu", true)
        );
        for (graphic, reason) in [
            (
                r#"(fp_poly (layers "F.Cu" "F.Mask") (layers "B.Cu" "B.Mask"))"#,
                "graphic repeats its layers clause",
            ),
            (
                r#"(fp_poly (layer "F.Cu") (layer "B.Cu"))"#,
                "graphic repeats its layer clause",
            ),
            (
                r#"(fp_poly (layer "F.Cu") (layers "F.Cu" "F.Mask"))"#,
                "graphic has both a layer and a layers clause",
            ),
        ] {
            assert_eq!(read(graphic), Err(reason.to_string()), "{graphic}");
        }
    }

    /// Whole-table check against the exact `(layers …)` block KiCad 10 writes
    /// when saving an empty new-project stub with `kicad-cli pcb upgrade --force`.
    #[test]
    fn default_layers_block_matches_kicad_10_stub_save() {
        let expected = "\
(layers
\t\t(0 \"F.Cu\" signal)
\t\t(2 \"B.Cu\" signal)
\t\t(9 \"F.Adhes\" user \"F.Adhesive\")
\t\t(11 \"B.Adhes\" user \"B.Adhesive\")
\t\t(13 \"F.Paste\" user)
\t\t(15 \"B.Paste\" user)
\t\t(5 \"F.SilkS\" user \"F.Silkscreen\")
\t\t(7 \"B.SilkS\" user \"B.Silkscreen\")
\t\t(1 \"F.Mask\" user)
\t\t(3 \"B.Mask\" user)
\t\t(17 \"Dwgs.User\" user \"User.Drawings\")
\t\t(19 \"Cmts.User\" user \"User.Comments\")
\t\t(21 \"Eco1.User\" user \"User.Eco1\")
\t\t(23 \"Eco2.User\" user \"User.Eco2\")
\t\t(25 \"Edge.Cuts\" user)
\t\t(27 \"Margin\" user)
\t\t(31 \"F.CrtYd\" user \"F.Courtyard\")
\t\t(29 \"B.CrtYd\" user \"B.Courtyard\")
\t\t(35 \"F.Fab\" user)
\t\t(33 \"B.Fab\" user)
\t\t(39 \"User.1\" user)
\t\t(41 \"User.2\" user)
\t\t(43 \"User.3\" user)
\t\t(45 \"User.4\" user)
\t)";
        let rendered = format_default_layers_block("\t", "\t", "\n");
        assert_eq!(rendered, expected);
        let parsed = table_layers(&parse_sexp(&rendered).unwrap());
        assert_eq!(parsed, default_layers());
    }
}
