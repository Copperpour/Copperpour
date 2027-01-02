//! `render_board_png` served with a `kicad-cli` that plots a real KiCad SVG.
//! The refusals it shares with the plot exports are in `copperpour-core`'s
//! `export_board_plot_tests.rs`.

use super::*;
use crate::test_support::fixture_path;
use crate::tools::ServerConfig;
use crate::tools::cli::test_support::write_script;
use base64::Engine as _;
use std::path::Path;

pub(in crate::tools) const BOARD: &str = "drc_ownership_j1.kicad_pcb";
const BACK_PARTS: &str = "specctra_outline_back_turned.kicad_pcb";
pub(in crate::tools) const PLOT: &[u8] =
    include_bytes!("../../../copperpour-core/tests/fixtures/drc_ownership_j1_front_kicad10.svg");
/// The board's outline to the edge of its 0.05 mm pen.
const OUTLINE: Region = Region {
    x_min: 119.975,
    y_min: 56.475,
    x_max: 160.025,
    y_max: 100.025,
};

pub(in crate::tools) struct Case {
    dir: tempfile::TempDir,
    pub(in crate::tools) board: PathBuf,
}

impl Case {
    pub(in crate::tools) fn new(board: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::copy(fixture_path(board), &path).unwrap();
        Self { dir, board: path }
    }

    pub(in crate::tools) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// A kicad-cli that records its arguments, plots `plot`, then runs `after`.
    pub(in crate::tools) fn cli(&self, plot: &[u8], after: [&str; 2]) -> PathBuf {
        let source = self.path("plot.svg");
        std::fs::write(&source, plot).unwrap();
        let [source, argv] = [source, self.path("argv.txt")].map(|path| path.display().to_string());
        let [unix, windows] = after;
        write_script(
            self.dir.path(),
            "fake-kicad-cli",
            &format!("#!/bin/sh\nprintf '%s ' \"$@\" > '{argv}'\ncp '{source}' \"$5\"\n{unix}\n"),
            &format!(
                "@echo off\r\necho %* > \"{argv}\"\r\ncopy /y \"{source}\" \"%~5\" > nul\r\n\
                 {windows}\r\nexit /b 0\r\n"
            ),
        )
    }

    async fn call(&self, cli: &Path, args: Value) -> CallToolResult {
        self.served("render_board_png", cli, args).await
    }

    pub(in crate::tools) async fn served(
        &self,
        tool: &str,
        cli: &Path,
        mut args: Value,
    ) -> CallToolResult {
        args["board"] = json!(self.board);
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: cli.display().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        crate::test_support::served_call(&handler, tool, args).await
    }

    /// The report of a render that works.
    async fn render(&self, args: Value) -> Value {
        let cli = self.cli(PLOT, ["", ""]);
        let result = self.call(&cli, args).await;
        assert!(!result.is_error, "{result:?}");
        assert_eq!(result.content.len(), 1, "an image nobody asked for");
        crate::test_support::result_json(&result)
    }

    /// The refusal of a call that leaves no PNG.
    async fn refusal(&self, cli: &Path, args: Value) -> Value {
        let result = self.call(cli, args).await;
        assert!(result.is_error, "{result:?}");
        assert!(!self.path("board-pcb.png").exists());
        crate::test_support::result_json(&result)
    }

    /// What kicad-cli was asked for. Windows quotes an argument with a comma.
    pub(in crate::tools) fn argv(&self) -> String {
        std::fs::read_to_string(self.path("argv.txt"))
            .unwrap()
            .replace('"', "")
    }

    fn png(&self) -> Vec<u8> {
        std::fs::read(self.path("board-pcb.png")).unwrap()
    }
}

fn picture(region: Option<Region>, mirrored: bool, ground: [u8; 3]) -> BoardPicture {
    BoardPicture {
        outline: Some(OUTLINE),
        frame: region.map_or(Frame::Board, Frame::Part),
        mirrored,
        ground,
    }
}

fn drawn(width_px: u32, picture: &BoardPicture) -> Vec<u8> {
    svg_board_to_png(PLOT, width_px, picture).unwrap().png
}

#[tokio::test]
async fn a_board_is_drawn_from_the_front_in_kicads_colours() {
    let case = Case::new(BOARD);
    let cli = case.cli(PLOT, ["", ""]);
    let result = case.call(&cli, json!({"inline": true})).await;
    assert!(!result.is_error, "{result:?}");

    let argv = case.argv();
    assert!(
        argv.contains(
            "--mode-single --layers F.Cu,F.Mask,F.SilkS,Edge.Cuts --exclude-drawing-sheet \
             --page-size-mode 1 --theme _builtin_default"
        ),
        "{argv}"
    );
    let png = case.png();
    assert!(png == drawn(1600, &picture(None, false, CANVAS)));
    let Some(crate::mcp::protocol::ToolContent::Image { data, .. }) = result.content.get(1) else {
        panic!("no image block: {result:?}");
    };
    let inline = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    assert!(inline == png);

    let body = crate::test_support::result_json(&result);
    assert_eq!(body["rendered"], json!(case.path("board-pcb.png")));
    assert_eq!(body["width_px"], 1600);
    assert_eq!(body["side"], "front");
    assert_eq!(
        body["sources"],
        json!({"board": "saved_board", "layers": "saved_board", "render": "kicad_cli"})
    );
}

#[tokio::test]
async fn the_back_is_drawn_mirrored_from_its_own_layers() {
    let case = Case::new(BOARD);
    let body = case.render(json!({"side": "back", "width_px": 400})).await;
    assert_eq!(body["side"], "back");
    assert_eq!(
        body["layers"],
        json!(["B.Cu", "B.Mask", "B.SilkS", "Edge.Cuts"])
    );
    assert!(
        case.argv()
            .contains("--layers B.Cu,B.Mask,B.SilkS,Edge.Cuts")
    );
    assert!(case.png() == drawn(400, &picture(None, true, CANVAS)));
}

#[tokio::test]
async fn given_layers_and_a_region_are_drawn_in_monochrome() {
    let case = Case::new(BOARD);
    let region = json!({"x_min": 130.0, "y_min": 85.0, "x_max": 150.0, "y_max": 99.0});
    let body = case
        .render(json!({
            "layers": ["Edge.Cuts", "F.Cu"], "region": region, "width_px": 500,
            "monochrome": true, "output": case.path("new/crop.png")
        }))
        .await;
    assert_eq!(body["region"], region);
    assert_eq!(body["layers"], json!(["Edge.Cuts", "F.Cu"]));
    assert_eq!(body["sources"]["layers"], "argument");
    assert!(
        case.argv()
            .contains("--layers Edge.Cuts,F.Cu --black-and-white")
    );
    let region = Region {
        x_min: 130.0,
        y_min: 85.0,
        x_max: 150.0,
        y_max: 99.0,
    };
    let png = std::fs::read(case.path("new/crop.png")).unwrap();
    assert!(png == drawn(500, &picture(Some(region), false, PAPER)));
}

#[tokio::test]
async fn a_reference_is_drawn_with_its_surroundings() {
    let case = Case::new(BOARD);
    let body = case.render(json!({"reference": "J1"})).await;
    let tree = parse_sexp(&std::fs::read_to_string(&case.board).unwrap()).unwrap();
    let j1 = footprint_bounds(&tree, board::footprints(&tree)[0]).unwrap();
    let asked = region_of(j1).grown(2.0);
    assert!(case.png() == drawn(1600, &picture(Some(asked), false, CANVAS)));
    assert_eq!(body["region"]["x_min"], json!(asked.x_min));
}

#[tokio::test]
async fn a_reference_is_seen_from_the_side_it_is_on_unless_told() {
    let case = Case::new(BACK_PARTS);
    let body = case.render(json!({"reference": "BK1"})).await;
    assert_eq!(body["side"], "back");
    assert_eq!(body["layers"][0], "B.Cu");
    let body = case
        .render(json!({"reference": "BK1", "side": "front"}))
        .await;
    assert_eq!(body["side"], "front");
    assert_eq!(body["layers"][0], "F.Cu");
}

#[tokio::test]
async fn an_argument_no_picture_can_be_made_from_is_refused() {
    let case = Case::new(BOARD);
    let cli = case.cli(PLOT, ["", ""]);
    let region =
        |x_min: f64, x_max: f64| json!({"x_min": x_min, "y_min": 57, "x_max": x_max, "y_max": 99});
    for (args, field, diagnostic) in [
        (
            json!({"region": region(300.0, 310.0)}),
            "region",
            "lies outside the board",
        ),
        (
            json!({"region": region(130.0, 130.5)}),
            "region",
            "at least 1 mm",
        ),
        (
            json!({"region": {"x_min": 130, "y_min": 57, "x_max": 150, "y_max": 57.5}}),
            "region",
            "at least 1 mm",
        ),
        (
            json!({"region": region(130.0, 140.0), "reference": "J1"}),
            "region",
            "cannot be given with 'reference'",
        ),
        (
            json!({"reference": "R99"}),
            "reference",
            "no footprint 'R99' on this board",
        ),
        (json!({"kiid": "R99"}), "kiid", "needs the 'reference'"),
        (json!({"reference": "J1", "kiid": ""}), "kiid", "empty"),
        (json!({"reference": ""}), "reference", "pass 'kiid'"),
        (json!({"side": "top"}), "side", "is not one of"),
        (json!({"width_px": 0}), "width_px", "minimum of 1"),
        (json!({"width_px": 4097}), "width_px", "maximum of 4096"),
        (
            json!({"region": region(130.0, 131.0), "width_px": 4096}),
            "width_px",
            "over the 8192 px limit",
        ),
    ] {
        let body = case.refusal(&cli, args).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains(diagnostic), "{body}");
    }
}

#[tokio::test]
async fn a_reference_two_footprints_share_needs_a_kiid() {
    const FIRST: &str = "11111111-1111-4111-8111-111111111111";
    const SECOND: &str = "22222222-2222-4222-8222-222222222222";
    let case = Case::new("field_style_duplicate_reference_kicad10.kicad_pcb");
    let cli = case.cli(PLOT, ["", ""]);
    let body = case.refusal(&cli, json!({"reference": "R1"})).await;
    assert_eq!(body["error"]["kind"], "ambiguous_target");
    assert_eq!(body["error"]["candidates"], json!([FIRST, SECOND]));
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("at (100, 50) mm"), "{message}");

    for (reference, kiid, diagnostic) in [
        ("R2", SECOND, "has reference 'R1', not 'R2'"),
        ("R1", "33333333", "No footprint on this board has KIID"),
    ] {
        let args = json!({"reference": reference, "kiid": kiid});
        let body = case.refusal(&cli, args).await;
        assert_eq!(body["error"]["kind"], "stale_target", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains(diagnostic), "{body}");
    }

    // Older files have a footprint's KIID as its `tstamp`.
    let board = std::fs::read_to_string(&case.board).unwrap();
    let older = board.replacen(
        &format!("(uuid \"{SECOND}\")"),
        &format!("(tstamp \"{SECOND}\")"),
        1,
    );
    assert_ne!(older, board);
    std::fs::write(&case.board, older).unwrap();
    let body = case
        .render(json!({"reference": "R1", "kiid": SECOND}))
        .await;
    let [x_min, x_max] = ["x_min", "x_max"].map(|x| body["region"][x].as_f64().unwrap());
    assert!(x_min > 105.0 && x_max < 115.0, "R1 is at x 110: {body}");

    std::fs::remove_file(case.path("board-pcb.png")).unwrap();
    std::fs::write(&case.board, board.replace(SECOND, FIRST)).unwrap();
    let body = case.refusal(&cli, json!({"reference": "R1"})).await;
    assert_eq!(body["error"]["field"], "reference", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.contains("do not tell them apart"), "{body}");
    let args = json!({"reference": "R1", "kiid": FIRST});
    let body = case.refusal(&cli, args).await;
    assert_eq!(body["error"]["field"], "kiid", "{body}");
}

#[tokio::test]
async fn a_picture_cannot_replace_a_kicad_file() {
    let case = Case::new(BOARD);
    let before = std::fs::read(&case.board).unwrap();
    for name in ["board.kicad_pcb", "board.kicad_pro", "board.KICAD_SCH"] {
        let args = json!({"output": case.path(name)});
        let body = case.refusal(&case.cli(PLOT, ["", ""]), args).await;
        assert_eq!(body["error"]["field"], "output", "{body}");
    }
    assert!(std::fs::read(&case.board).unwrap() == before);
}

/// A call that does not come through dispatch meets no schema.
#[test]
fn a_value_outside_the_schema_is_refused_by_the_handler_too() {
    for (field, value) in [
        ("side", json!("top")),
        ("width_px", json!(0)),
        ("width_px", json!(4097)),
    ] {
        let refused = parse_request(&json!({field: value}), PathBuf::from("a.kicad_pcb"));
        let body = crate::test_support::result_json(&refused.err().unwrap());
        assert_eq!(body["error"]["field"], field, "{body}");
    }
}

#[tokio::test]
async fn a_plot_that_gives_no_picture_is_refused() {
    let nothing = br#"<svg xmlns="http://www.w3.org/2000/svg" width="297mm" height="210mm"/>"#;
    let case = Case::new("new_project_kicad10.kicad_pcb");
    let body = case.refusal(&case.cli(nothing, ["", ""]), json!({})).await;
    assert_eq!(body["error"]["field"], "layers", "{body}");

    let body = case
        .refusal(&case.cli(b"plotted", ["", ""]), json!({}))
        .await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
}

/// R1 parked far off the board, on a layer that draws nothing there.
#[tokio::test]
async fn a_reference_outside_everything_drawn_is_refused_by_name() {
    let case = Case::new(BACK_PARTS);
    let board = std::fs::read_to_string(&case.board).unwrap();
    let parked = board.replacen("(at 100 50)", "(at 400 50)", 1);
    assert_ne!(parked, board);
    std::fs::write(&case.board, parked).unwrap();
    let cli = case.cli(PLOT, ["", ""]);
    let args = json!({"reference": "R1", "layers": ["Edge.Cuts"]});
    let body = case.refusal(&cli, args).await;
    assert_eq!(body["error"]["field"], "reference", "{body}");
}

#[tokio::test]
async fn a_board_changed_during_the_plot_is_not_drawn() {
    let case = Case::new(BOARD);
    let board = case.board.display();
    let cli = case.cli(
        PLOT,
        [
            &format!("echo >> '{board}'"),
            &format!("echo.>> \"{board}\""),
        ],
    );
    let body = case.refusal(&cli, json!({})).await;
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
}

#[tokio::test]
async fn a_kicad_cli_that_cannot_plot_the_board_is_a_typed_refusal() {
    let case = Case::new(BOARD);
    let cli = case.cli(PLOT, ["exit 3", "exit /b 3"]);
    let body = case.refusal(&cli, json!({})).await;
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");

    let absent = case.path("no-such-kicad-cli");
    let body = case.refusal(&absent, json!({})).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
}

#[tokio::test]
async fn an_output_taken_during_the_plot_is_refused() {
    let case = Case::new(BOARD);
    let output = case.path("board-pcb.png");
    let mkdir = [
        format!("mkdir '{}'", output.display()),
        format!("mkdir \"{}\"", output.display()),
    ];
    let cli = case.cli(PLOT, mkdir.each_ref().map(String::as_str));
    let result = case.call(&cli, json!({})).await;
    let body = crate::test_support::result_json(&result);
    assert_eq!(body["error"]["field"], "output", "{body}");
    assert!(output.is_dir());
}

#[tokio::test]
async fn a_file_the_footprint_cannot_be_read_from_is_malformed() {
    let case = Case::new(BOARD);
    let cli = case.cli(PLOT, ["", ""]);
    let board = std::fs::read_to_string(&case.board).unwrap();
    let no_pad_size = board.replacen("(size 1.78 1.02)", "", 1);
    assert_ne!(no_pad_size, board);
    for source in [no_pad_size.as_str(), "(kicad_sch (version 20260306))"] {
        std::fs::write(&case.board, source).unwrap();
        let body = case.refusal(&cli, json!({"reference": "J1"})).await;
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    }
}
