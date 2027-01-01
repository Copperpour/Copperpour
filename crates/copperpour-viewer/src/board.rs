//! The PCB drawing: one kicad-cli run plots each layer to an SVG of its own, and
//! the plots are stacked into a single SVG whose layers the page shows and hides.
use crate::browser::{parse_svg, run_cli};
use copperpour_sexp::layers::{self, Layer, is_copper_name, shown_names, table_canonical_names};
use std::{path::Path, time::Duration};
use tokio::sync::watch;

/// Plot `board`, naming it in each error. A layer that could not be plotted is an
/// error beside the drawing of the others.
pub(crate) async fn render(
    board: &Path,
    cli: &str,
    timeout: Duration,
    stop: watch::Receiver<bool>,
) -> (Option<String>, Vec<String>) {
    let (svg, errors) = match plot(board, cli, timeout, stop).await {
        Ok((svg, errors)) => (Some(svg), errors),
        Err(error) => (None, vec![error]),
    };
    let name = board.file_name().unwrap_or_default().to_string_lossy();
    let errors = errors.iter().map(|error| format!("{name}: {error}"));
    (svg, errors.collect())
}

async fn plot(
    board: &Path,
    cli: &str,
    timeout: Duration,
    mut stop: watch::Receiver<bool>,
) -> Result<(String, Vec<String>), String> {
    let batch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (src, out) = (batch.path().join("src"), batch.path().join("out"));
    let text = std::fs::read_to_string(board).map_err(|e| format!("read board: {e}"))?;
    let tree = copperpour_sexp::parse_sexp(&text).map_err(|e| format!("read board: {e}"))?;
    let drawn = drawn_layers(&layers::layers(&tree));

    // Plotted from a copy for the reasons `snapshot_tree` gives.
    let copy = src.join(board.file_name().ok_or("board has no file name")?);
    [&src, &out]
        .into_iter()
        .try_for_each(std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&copy, &text))
        .map_err(|e| format!("board snapshot copy failed: {e}"))?;
    crate::snapshot_project(board, &src)?;

    let names: Vec<_> = drawn.iter().map(|(name, _)| name.as_str()).collect();
    let mut command = tokio::process::Command::new(cli);
    command
        .args(["pcb", "export", "svg", "--output"])
        .arg(&out)
        .args(["--mode-multi", "--exclude-drawing-sheet"])
        // The page, not the board's outline: parts can lie outside it.
        .args(["--page-size-mode", "1"])
        .args(["--layers", &names.join(",")])
        .arg(&copy);
    let run = run_cli(command, timeout, &mut stop)
        .await
        .ok_or("viewer is closing")??;

    let stem = copy.file_stem().unwrap_or_default().to_string_lossy();
    let mut drawing = String::new();
    let mut errors = Vec::new();
    for (name, shown) in &drawn {
        let file = out.join(format!("{stem}-{}.svg", plot_suffix(shown)));
        let plot = std::fs::read_to_string(file).unwrap_or_default();
        if !add_layer(&mut drawing, name, shown, &plot) {
            errors.push(format!("layer {name} was not plotted"));
        }
    }
    if drawing.is_empty() {
        return Err(format!(
            "renderer produced no valid nonempty SVG: {}",
            run.diagnostic
        ));
    }
    drawing.push_str("</svg>");
    if !run.status.success() {
        errors.push(format!(
            "renderer exited unsuccessfully; valid SVG retained: {}",
            run.diagnostic
        ));
    }
    Ok((drawing, errors))
}

/// The layers of a board with this layer `table` that the page draws, as
/// `(canonical, shown)` names. Seen from the front, bottom first; each side's
/// silkscreen lies over its copper, to be readable with the other side hidden.
fn drawn_layers(table: &[Layer]) -> Vec<(String, String)> {
    let on_board = table_canonical_names(table);
    let shown = shown_names(table);
    let inner = shown.iter().map(|(name, _)| name.as_str()).filter(|name| {
        is_copper_name(name)
            && !matches!(*name, "F.Cu" | "B.Cu")
            && on_board.iter().any(|layer| layer == name)
    });
    ["B.Cu", "B.Mask", "B.SilkS"]
        .into_iter()
        .chain(inner.rev())
        .chain(["F.Cu", "F.Mask", "F.SilkS", "Edge.Cuts"])
        .filter_map(|name| shown.iter().find(|(layer, _)| layer == name).cloned())
        .collect()
}

/// What `PCB_PLOTTER::BuildPlotFileName` appends to the board's name for a layer.
fn plot_suffix(shown: &str) -> String {
    shown.trim().replace(
        ['*', '?', '\\', '/', ':', '"', '<', '>', '|', '%', '.'],
        "_",
    )
}

/// Draw a layer's `plot` over `drawing`, in a `<g data-layer>` of its own. The plots
/// of one run share their page, so the first one's `<svg>` tag opens the drawing.
/// `false` when `plot` is no SVG.
fn add_layer(drawing: &mut String, name: &str, shown: &str, plot: &str) -> bool {
    let Some(document) = parse_svg(plot) else {
        return false;
    };
    let root = document.root_element();
    let Some(content) = root.first_child() else {
        return false;
    };
    if drawing.is_empty() {
        drawing.push_str(&plot[root.range().start..content.range().start]);
    }
    drawing.push_str(&format!(
        r#"<g data-layer="{}" data-name="{}">"#,
        escape_attribute(name),
        escape_attribute(shown)
    ));
    for child in root.children().filter(|child| child.is_element()) {
        // Each plot is titled with its file's name; the drawing is not.
        if !matches!(child.tag_name().name(), "title" | "desc") {
            drawing.push_str(&plot[child.range()]);
        }
    }
    drawing.push_str("</g>\n");
    true
}

fn escape_attribute(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(board: &str) -> Vec<(String, String)> {
        let tree = copperpour_sexp::parse_sexp(board).unwrap();
        drawn_layers(&layers::layers(&tree))
    }

    #[test]
    fn layers_are_drawn_bottom_first_under_the_names_kicad_shows() {
        let two_layers = drawn(include_str!(
            "../../copperpour-sexp/tests/fixtures/ecc83-pp.kicad_pcb"
        ));
        let named = |(name, shown): &(String, String)| format!("{name}={shown}");
        assert_eq!(
            two_layers.iter().map(named).collect::<Vec<_>>(),
            [
                "B.Cu=bottom_cu",
                "B.Mask=B.Mask",
                "B.SilkS=B.Silkscreen",
                "F.Cu=top_cu",
                "F.Mask=F.Mask",
                "F.SilkS=F.Silkscreen",
                "Edge.Cuts=Edge.Cuts",
            ]
        );
        let eight_layers = drawn(include_str!(
            "../../copperpour-core/tests/fixtures/models-3d/royalblue.kicad_pcb"
        ));
        let copper = eight_layers.iter().map(|(name, _)| name.as_str());
        assert_eq!(
            copper
                .filter(|name| is_copper_name(name))
                .collect::<Vec<_>>(),
            [
                "B.Cu", "In6.Cu", "In5.Cu", "In4.Cu", "In3.Cu", "In2.Cu", "In1.Cu", "F.Cu"
            ]
        );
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

    #[test]
    fn plots_are_stacked_into_one_svg_without_their_titles() {
        let plot = |shape: &str| {
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd"> <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 297 210"><title>SVG Image created as a.svg</title><desc>Image generated by PCBNEW</desc><g id="{shape}"/></svg>"#
            )
        };
        let mut drawing = String::new();
        assert!(add_layer(
            &mut drawing,
            "B.Cu",
            r#"<"back" & 1>"#,
            &plot("below")
        ));
        assert!(!add_layer(&mut drawing, "In1.Cu", "In1.Cu", ""));
        assert!(add_layer(&mut drawing, "F.Cu", "F.Cu", &plot("above")));
        drawing.push_str("</svg>");

        let document = parse_svg(&drawing).expect("one SVG document");
        let root = document.root_element();
        assert_eq!(root.attribute("viewBox"), Some("0 0 297 210"));
        let stacked: Vec<_> = root
            .children()
            .filter(|child| child.is_element())
            .map(|layer| {
                let shapes: Vec<_> = layer
                    .children()
                    .map(|shape| shape.attribute("id"))
                    .collect();
                (
                    layer.attribute("data-layer"),
                    layer.attribute("data-name"),
                    shapes,
                )
            })
            .collect();
        assert_eq!(
            stacked,
            [
                (Some("B.Cu"), Some(r#"<"back" & 1>"#), vec![Some("below")]),
                (Some("F.Cu"), Some("F.Cu"), vec![Some("above")]),
            ]
        );
    }
}
