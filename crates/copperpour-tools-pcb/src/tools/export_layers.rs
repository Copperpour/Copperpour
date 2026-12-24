//! Refuses names in an export's `layers` argument that KiCad does not know or
//! the board does not have (#1831).
//!
//! `kicad-cli` leaves most of them out and still exits with 0:
//! `PCBNEW_JOBS_HANDLER::convertLayerArg` drops a name it does not know,
//! `PCB_PLOTTER::Plot` skips a copper layer the board does not have, and
//! `JobExportGerbers` skips every layer the board does not have. PDF, SVG and
//! DXF plot a non-copper layer the board does not have; that is refused too.

use crate::mcp::protocol::CallToolResult;
use crate::tools::invalid_arg;
use copperpour_sexp::layers::{
    self, Layer, default_layers, is_canonical_name, is_copper_name, kicad_id,
};
use std::collections::HashMap;

/// The layers every board has, also one whose file does not list them
/// (`BOARD_DESIGN_SETTINGS::SetEnabledLayers`).
const MANDATORY: [&str; 6] = ["F.Cu", "B.Cu", "F.CrtYd", "B.CrtYd", "Edge.Cuts", "Margin"];

/// Refuse `requested` when any of its names is unknown to KiCad or names a
/// layer the board with this layer `table` does not have. The refusal lists them all.
pub(super) fn skipped_layers_refusal(
    requested: &[String],
    table: &[Layer],
) -> Option<CallToolResult> {
    let canonical = canonical_names(table);
    let displayed = displayed_names(table, &canonical);
    let on_board = canonical
        .iter()
        .map(String::as_str)
        .chain(MANDATORY)
        .collect::<Vec<_>>();
    let mut unknown = Vec::new();
    let mut missing = Vec::new();
    // kicad-cli gets the names joined with commas, splits them there and trims
    // ASCII whitespace only (`wxString::Trim`).
    for name in requested.iter().flat_map(|entry| entry.split(',')) {
        let name = name.trim_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
        let named = match displayed.get(name) {
            Some(layer) => Some(NamedLayers::One(layer.clone())),
            None => named_layers(name),
        };
        let list = match named {
            None => &mut unknown,
            Some(named) if on_board.iter().any(|layer| named.contains(layer)) => continue,
            Some(_) => &mut missing,
        };
        let quoted = format!("'{name}'");
        if !list.contains(&quoted) {
            list.push(quoted);
        }
    }
    let problems = [
        ("KiCad knows no layer named", unknown),
        ("the board does not have", missing),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(problem, names)| format!("{problem} {}", names.join(", ")))
    .collect::<Vec<_>>();
    if problems.is_empty() {
        return None;
    }
    let available = table
        .iter()
        .map(|layer| layer.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(invalid_arg(
        "layers",
        format!(
            "{}. Nothing was exported. The board's layer table lists {available}.",
            problems.join("; ")
        ),
    ))
}

/// The canonical name of each layer in `table`. Before KiCad 6 a renamed
/// copper layer has only its new name there, and KiCad goes by the position
/// (`PCB_IO_KICAD_SEXPR_PARSER::parseLayers`): `F.Cu` first, `B.Cu` last.
fn canonical_names(table: &[Layer]) -> Vec<String> {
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

/// The canonical name of the layer KiCad finds under each displayed name, which
/// `convertLayerArg` looks up first (`layerUserMasks`). That is the board's own
/// name for a layer it has, else the one KiCad shows (`BOARD::GetLayerName`).
/// When two layers display the same name, the one with the higher id wins: a
/// two-layer board whose `F.Cu` is named `In1.Cu` has no layer `In1.Cu`.
fn displayed_names(table: &[Layer], canonical: &[String]) -> HashMap<String, String> {
    let shown = default_layers()
        .into_iter()
        .filter_map(|layer| Some((layer.name, layer.user_name?)))
        .collect::<HashMap<_, _>>();
    let own = table
        .iter()
        .zip(canonical)
        .filter_map(|(layer, canonical)| {
            // Before KiCad 6 the table has the new name in place of the canonical one.
            let renamed = (layer.name != *canonical).then_some(&layer.name);
            let name = renamed.or(layer.user_name.as_ref())?;
            (!name.is_empty()).then_some((canonical, name))
        })
        .collect::<HashMap<_, _>>();
    // Boards from KiCad 3 can have translated names, which are kept as they are.
    let translated = canonical.iter().filter(|name| !is_canonical_name(name));
    let mut layers = layers::canonical_names()
        .chain(translated.cloned())
        .collect::<Vec<_>>();
    layers.sort_by_key(|name| kicad_id(name));
    layers
        .into_iter()
        .map(|name| {
            let displayed = own
                .get(&name)
                .copied()
                .or(shown.get(&name))
                .unwrap_or(&name);
            (displayed.clone(), name)
        })
        .collect()
}

/// What a name that no layer displays stands for in `convertLayerArg`.
enum NamedLayers {
    One(String),
    /// `*.SilkS`: this suffix after `F.` and `B.`.
    BothSides(&'static str),
    All,
    Copper,
    InnerCopper,
}

impl NamedLayers {
    fn contains(&self, layer: &str) -> bool {
        let outer =
            |suffix: &str| matches!(layer.split_once('.'), Some(("F" | "B", s)) if s == suffix);
        match self {
            Self::One(name) => name == layer,
            Self::BothSides(suffix) => outer(suffix),
            Self::All => true,
            Self::Copper => is_copper_name(layer),
            Self::InnerCopper => is_copper_name(layer) && !outer("Cu"),
        }
    }
}

/// `None` for a name KiCad does not know.
fn named_layers(name: &str) -> Option<NamedLayers> {
    if is_canonical_name(name) {
        return Some(NamedLayers::One(name.to_owned()));
    }
    Some(match name {
        "*" => NamedLayers::All,
        "*.Cu" => NamedLayers::Copper,
        "*In.Cu" => NamedLayers::InnerCopper,
        "F&B.Cu" => NamedLayers::BothSides("Cu"),
        "*.Adhes" | "*.Adhesive" => NamedLayers::BothSides("Adhes"),
        "*.Paste" => NamedLayers::BothSides("Paste"),
        "*.Mask" => NamedLayers::BothSides("Mask"),
        "*.SilkS" | "*.Silkscreen" => NamedLayers::BothSides("SilkS"),
        "*.Fab" => NamedLayers::BothSides("Fab"),
        "*.CrtYd" | "*.Courtyard" => NamedLayers::BothSides("CrtYd"),
        // The names KiCad shows, such as F.Silkscreen, are the ones it gives
        // the layers of a new board.
        _ => {
            let layer = default_layers()
                .into_iter()
                .find(|layer| layer.user_name.as_deref() == Some(name))?;
            NamedLayers::One(layer.name)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use copperpour_sexp::layers::layers;
    use copperpour_sexp::parser::parse_sexp;

    fn table(entries: &str) -> Vec<Layer> {
        layers(&parse_sexp(&format!("(kicad_pcb (layers {entries}))")).unwrap())
    }

    /// The refusal's message up to the list of the board's layers.
    fn refused(requested: &[&str], table: &[Layer]) -> Option<String> {
        let requested = requested.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let refusal = skipped_layers_refusal(&requested, table)?;
        let body = copperpour_tool_api::test_support::result_json(&refusal);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "layers", "{body}");
        let message = body["message"].as_str().unwrap();
        let (problem, _) = message.split_once(". Nothing was exported.").unwrap();
        Some(
            problem
                .trim_start_matches("Argument 'layers' is invalid: ")
                .to_owned(),
        )
    }

    const TWO_LAYERS: &str = r#"(0 "F.Cu" signal "Top") (2 "B.Cu" signal)
        (5 "F.SilkS" user "F.Silkscreen") (1 "F.Mask" user) (25 "Edge.Cuts" user)"#;

    #[test]
    fn every_name_kicad_plots_is_accepted() {
        let board = table(TWO_LAYERS);
        for name in [
            "F.Cu",
            "Top",
            " F.Cu ",
            "\tF.Cu\x0b\r\n",
            "F.Cu,B.Cu",
            "F.Cu, B.Cu",
            "F.SilkS",
            "F.Silkscreen",
            "Edge.Cuts",
            "*",
            "*.Cu",
            "F&B.Cu",
            "*.SilkS",
            "*.Silkscreen",
            "*.Mask",
        ] {
            assert_eq!(refused(&[name], &board), None, "{name}");
        }
        let four =
            table(r#"(0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" signal) (2 "B.Cu" signal)"#);
        assert_eq!(refused(&["*In.Cu", "In2.Cu"], &four), None);
    }

    #[test]
    fn the_layers_every_board_has_need_no_table_entry() {
        let board = table(r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#);
        for name in MANDATORY
            .iter()
            .chain(&["F.Courtyard", "*.CrtYd", "*.Courtyard"])
        {
            assert_eq!(refused(&[name], &board), None, "{name}");
        }
        assert_eq!(
            refused(&["F.Fab"], &board).as_deref(),
            Some("the board does not have 'F.Fab'")
        );
    }

    #[test]
    fn every_name_of_a_new_board_is_accepted() {
        let board = default_layers();
        for layer in &board {
            for name in [Some(&layer.name), layer.user_name.as_ref()]
                .into_iter()
                .flatten()
            {
                assert_eq!(refused(&[name], &board), None, "{name}");
            }
        }
        for group in [
            "*.Adhes",
            "*.Adhesive",
            "*.Paste",
            "*.Fab",
            "*.CrtYd",
            "*.Courtyard",
        ] {
            assert_eq!(refused(&[group], &board), None, "{group}");
        }
    }

    #[test]
    fn every_skipped_name_is_listed_once() {
        let board = table(TWO_LAYERS);
        for (requested, problem) in [
            (
                &["F.Cu", "F.Silk"][..],
                "KiCad knows no layer named 'F.Silk'",
            ),
            (&["F.Cu", "In20.Cu"], "the board does not have 'In20.Cu'"),
            (
                &["Nope", "In20.Cu", "F.Cu,In1.Cu", "nope", "In20.Cu"],
                "KiCad knows no layer named 'Nope', 'nope'; the board does not have 'In20.Cu', 'In1.Cu'",
            ),
            (&["*In.Cu"], "the board does not have '*In.Cu'"),
            (&["*.Fab"], "the board does not have '*.Fab'"),
            (&["B.Silkscreen"], "the board does not have 'B.Silkscreen'"),
            (
                &["User.9", "Rescue"],
                "the board does not have 'User.9', 'Rescue'",
            ),
            (
                &["F.Cu", "B.Cu\u{a0}"],
                "KiCad knows no layer named 'B.Cu\u{a0}'",
            ),
            (&["f.cu"], "KiCad knows no layer named 'f.cu'"),
            (&["F.Cu", ""], "KiCad knows no layer named ''"),
        ] {
            assert_eq!(refused(requested, &board).as_deref(), Some(problem));
        }
    }

    #[test]
    fn the_refusal_lists_the_boards_layers() {
        let refusal = skipped_layers_refusal(&["Nope".into()], &table(TWO_LAYERS)).unwrap();
        let body = copperpour_tool_api::test_support::result_json(&refusal);
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .ends_with("The board's layer table lists F.Cu, B.Cu, F.SilkS, F.Mask, Edge.Cuts."),
            "{body}"
        );
    }

    /// Each case is what kicad-cli 10.0.9 did for `--layers <name>` on a board
    /// without B.SilkS, B.Fab, F.Adhes and User.2 where one layer has that name.
    #[test]
    fn a_name_two_layers_display_is_the_later_layers() {
        for (layer, name, plotted) in [
            ("F.Cu", "In1.Cu", false),
            ("F.Fab", "In1.Cu", true),
            ("F.Cu", "B.Cu", true),
            ("F.Cu", "B.Fab", false),
            ("F.Fab", "B.Fab", true),
            ("F.Cu", "B.Silkscreen", false),
            ("F.Fab", "B.Silkscreen", true),
            // KiCad shows B.SilkS as B.Silkscreen, so this is only F.Cu's name.
            ("F.Cu", "B.SilkS", true),
            ("F.Fab", "User.2", false),
            ("F.Fab", "Rescue", false),
            ("User.1", "Rescue", true),
            ("F.Cu", "*In.Cu", true),
        ] {
            let mut board = default_layers();
            board.retain(|layer| {
                !["B.SilkS", "B.Fab", "F.Adhes", "User.2"].contains(&layer.name.as_str())
            });
            let renamed = board.iter_mut().find(|entry| entry.name == layer).unwrap();
            renamed.user_name = Some(name.to_owned());
            let expected = (!plotted).then(|| format!("the board does not have '{name}'"));
            assert_eq!(refused(&[name], &board), expected, "{layer} named {name}");
        }
    }

    #[test]
    fn an_empty_name_on_the_board_names_no_layer() {
        let board = table(r#"(0 "F.Cu" signal "") (2 "B.Cu" signal)"#);
        assert_eq!(
            refused(&[""], &board).as_deref(),
            Some("KiCad knows no layer named ''")
        );
    }

    #[test]
    fn copper_layers_renamed_before_kicad_6_keep_their_canonical_names() {
        let board = table(
            "(0 Top signal) (1 GND power) (2 PWR power) (31 Bottom signal) (44 Edge.Cuts user)",
        );
        for name in [
            "Top", "F.Cu", "GND", "In1.Cu", "PWR", "In2.Cu", "Bottom", "B.Cu", "*In.Cu",
        ] {
            assert_eq!(refused(&[name], &board), None, "{name}");
        }
        assert_eq!(
            refused(&["In3.Cu"], &board).as_deref(),
            Some("the board does not have 'In3.Cu'")
        );
        let translated = table("(15 Fronte signal) (0 Retro signal) (21 Serigrafia.Fronte user)");
        assert_eq!(refused(&["Fronte", "Serigrafia.Fronte"], &translated), None);
        let hidden = table("(0 Top signal hide) (31 Bottom signal)");
        assert_eq!(refused(&["Top", "F.Cu"], &hidden), None);
        assert_eq!(
            refused(&["hide"], &hidden).as_deref(),
            Some("KiCad knows no layer named 'hide'")
        );
    }
}
