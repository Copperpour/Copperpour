//! KiCad 11 `kicad-cli gerber` subcommands: `info`, `diff`, and `convert png`.
//!
//! All commands always pass `--strict` so malformed inputs exit with
//! [`EXIT_INVALID_INPUT_FILE`] instead of printing parse diagnostics to stdout
//! alongside bogus empty JSON.

use super::*;
use serde::{Deserialize, Serialize};

/// Linear units accepted by `kicad-cli gerber info --units` and
/// `kicad-cli gerber convert png --units`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GerberUnits {
    Mm,
    Inch,
    Mils,
}

impl GerberUnits {
    pub fn as_cli_arg(self) -> &'static str {
        match self {
            Self::Mm => "mm",
            Self::Inch => "inch",
            Self::Mils => "mils",
        }
    }

    /// Map a unit string emitted by `kicad-cli gerber` JSON (`"mm"`, `"in"`,
    /// `"inch"`, `"mils"`) to its corresponding area unit label.
    pub fn area_units_from_cli(units: &str) -> &'static str {
        match units {
            "mm" => "mm^2",
            "in" | "inch" => "in^2",
            "mils" => "mils^2",
            _ => "",
        }
    }
}

/// Y increases downward, as on a KiCad board: `kicad-cli gerber info` negates
/// the file's own Y. `origin_x`/`origin_y` is the top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GerberBoundingBox {
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

/// JSON output of `kicad-cli gerber info --format json --area --strict`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GerberInfo {
    pub filename: String,
    #[serde(rename = "type")]
    pub file_type: String,
    pub units: String,
    pub item_count: u64,
    pub aperture_count: u64,
    pub bounding_box: GerberBoundingBox,
    pub copper_area: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GerberDiffDelta {
    pub area: f64,
    pub percent: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GerberDiffArea {
    pub area: f64,
}

/// JSON output of `kicad-cli gerber diff --format json --strict`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GerberDiff {
    pub reference_file: String,
    pub comparison_file: String,
    pub units: String,
    pub reference: GerberDiffArea,
    pub comparison: GerberDiffArea,
    pub overlap: GerberDiffArea,
    pub additions: GerberDiffDelta,
    pub removals: GerberDiffDelta,
    pub net_change: GerberDiffDelta,
    pub total_diff_percent: f64,
    pub max_diff_percent: f64,
    pub within_threshold: bool,
}

/// Shared options for `kicad-cli gerber diff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GerberDiffOptions {
    /// When `false` (the default for comparing two exports of the same board),
    /// `--no-align` is passed so bounding-box shifts are caught instead of
    /// silently aligned.
    pub align_bounding_boxes: bool,
    pub tolerance_nm: u64,
}

/// Extra options for `kicad-cli gerber diff --format png`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GerberDiffPngOptions {
    pub diff: GerberDiffOptions,
    pub dpi: u32,
    pub antialias: bool,
    pub transparent: bool,
}

/// Viewport crop for `kicad-cli gerber convert png`, in the same Y-down frame as
/// [`GerberBoundingBox`]. [`gerber_convert_png_args`] converts it to KiCad's flags.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GerberViewport {
    pub units: GerberUnits,
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

/// Options for `kicad-cli gerber convert png`.
#[derive(Debug, Clone, PartialEq)]
pub struct GerberPngOptions {
    pub dpi: u32,
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
    pub antialias: bool,
    pub transparent: bool,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub viewport: Option<GerberViewport>,
}

pub fn gerber_info_args(file: &str, units: GerberUnits) -> Vec<String> {
    vec![
        "gerber".into(),
        "info".into(),
        "--format".into(),
        "json".into(),
        "--area".into(),
        "--strict".into(),
        "--units".into(),
        units.as_cli_arg().into(),
        file.into(),
    ]
}

fn push_diff_common_args(args: &mut Vec<String>, format: &str, options: &GerberDiffOptions) {
    args.extend([
        "gerber".into(),
        "diff".into(),
        "--format".into(),
        format.into(),
        "--strict".into(),
    ]);
    if !options.align_bounding_boxes {
        args.push("--no-align".into());
    }
    args.push("--tolerance".into());
    args.push(options.tolerance_nm.to_string());
}

pub fn gerber_diff_json_args(
    reference: &str,
    comparison: &str,
    options: &GerberDiffOptions,
) -> Vec<String> {
    let mut args = Vec::new();
    push_diff_common_args(&mut args, "json", options);
    args.push(reference.into());
    args.push(comparison.into());
    args
}

pub fn gerber_diff_png_args(
    reference: &str,
    comparison: &str,
    output: &str,
    options: &GerberDiffPngOptions,
) -> Vec<String> {
    let mut args = Vec::new();
    push_diff_common_args(&mut args, "png", &options.diff);
    args.push("--dpi".into());
    args.push(options.dpi.to_string());
    if !options.antialias {
        args.push("--no-antialias".into());
    }
    if options.transparent {
        args.push("--transparent".into());
    }
    args.push("--output".into());
    args.push(output.into());
    args.push(reference.into());
    args.push(comparison.into());
    args
}

pub fn gerber_convert_png_args(
    file: &str,
    output: &str,
    options: &GerberPngOptions,
) -> Vec<String> {
    let mut args = vec![
        "gerber".into(),
        "convert".into(),
        "png".into(),
        "--strict".into(),
        "--output".into(),
        output.into(),
        "--dpi".into(),
        options.dpi.to_string(),
    ];
    if let Some(width) = options.width_px {
        args.push("--width".into());
        args.push(width.to_string());
    }
    if let Some(height) = options.height_px {
        args.push("--height".into());
        args.push(height.to_string());
    }
    if !options.antialias {
        args.push("--no-antialias".into());
    }
    if options.transparent {
        args.push("--transparent".into());
    }
    if let Some(foreground) = &options.foreground {
        args.push("--foreground".into());
        args.push(foreground.clone());
    }
    if let Some(background) = &options.background {
        args.push("--background".into());
        args.push(background.clone());
    }
    if let Some(viewport) = &options.viewport {
        args.push("--units".into());
        args.push(viewport.units.as_cli_arg().into());
        args.push("--origin-x".into());
        args.push(viewport.origin_x.to_string());
        // `--origin-y` is the window's lower edge in the file's own Y-up frame.
        // Subtracting from 0.0 keeps a zero edge from printing as "-0".
        args.push("--origin-y".into());
        args.push((0.0 - (viewport.origin_y + viewport.height)).to_string());
        args.push("--window-width".into());
        args.push(viewport.width.to_string());
        args.push("--window-height".into());
        args.push(viewport.height.to_string());
    }
    args.push(file.into());
    args
}

pub async fn gerber_info(cli: &str, file: &Path, units: GerberUnits) -> Result<GerberInfo> {
    let file_arg = file.to_string_lossy();
    let args = gerber_info_args(&file_arg, units);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let stdout = run_cli(cli, &refs, long_timeout()).await?;
    serde_json::from_str::<GerberInfo>(stdout.trim()).with_context(|| {
        format!(
            "kicad-cli gerber info returned invalid JSON for '{}'",
            file.display()
        )
    })
}

pub async fn gerber_diff_json(
    cli: &str,
    reference: &Path,
    comparison: &Path,
    options: &GerberDiffOptions,
) -> Result<GerberDiff> {
    let ref_arg = reference.to_string_lossy();
    let cmp_arg = comparison.to_string_lossy();
    let args = gerber_diff_json_args(&ref_arg, &cmp_arg, options);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let stdout = run_cli(cli, &refs, long_timeout()).await?;
    serde_json::from_str::<GerberDiff>(stdout.trim()).with_context(|| {
        format!(
            "kicad-cli gerber diff returned invalid JSON for '{}' vs '{}'",
            reference.display(),
            comparison.display()
        )
    })
}

pub async fn gerber_diff_png(
    cli: &str,
    reference: &Path,
    comparison: &Path,
    output: &Path,
    options: &GerberDiffPngOptions,
) -> Result<Vec<u8>> {
    let ref_arg = reference.to_string_lossy();
    let cmp_arg = comparison.to_string_lossy();
    let out_arg = output.to_string_lossy();
    let args = gerber_diff_png_args(&ref_arg, &cmp_arg, &out_arg, options);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_cli(cli, &refs, long_timeout()).await?;
    verify_nonempty_file(output, "Gerber diff PNG").await?;
    tokio::fs::read(output)
        .await
        .with_context(|| format!("failed to read Gerber diff PNG '{}'", output.display()))
}

pub async fn gerber_convert_png(
    cli: &str,
    file: &Path,
    output: &Path,
    options: &GerberPngOptions,
) -> Result<Vec<u8>> {
    let file_arg = file.to_string_lossy();
    let out_arg = output.to_string_lossy();
    let args = gerber_convert_png_args(&file_arg, &out_arg, options);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_cli(cli, &refs, long_timeout()).await?;
    verify_nonempty_file(output, "Gerber PNG").await?;
    tokio::fs::read(output)
        .await
        .with_context(|| format!("failed to read Gerber PNG '{}'", output.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/gerber_kicad11")
            .join(name);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed reading fixture {}: {e}", path.display()))
    }

    #[test]
    fn info_args_always_include_strict_area_json_and_units() {
        let args = gerber_info_args("board-F_Cu.gtl", GerberUnits::Inch);
        assert_eq!(
            args,
            vec![
                "gerber",
                "info",
                "--format",
                "json",
                "--area",
                "--strict",
                "--units",
                "inch",
                "board-F_Cu.gtl"
            ]
        );
    }

    #[test]
    fn diff_json_args_pass_no_align_by_default_and_omit_when_aligned() {
        let default_args = gerber_diff_json_args(
            "a.gtl",
            "b.gtl",
            &GerberDiffOptions {
                align_bounding_boxes: false,
                tolerance_nm: 0,
            },
        );
        assert!(default_args.contains(&"--strict".to_string()));
        assert!(default_args.contains(&"--no-align".to_string()));
        assert_eq!(
            &default_args[default_args.len() - 4..],
            &["--tolerance", "0", "a.gtl", "b.gtl"]
        );

        let aligned_args = gerber_diff_json_args(
            "a.gtl",
            "b.gtl",
            &GerberDiffOptions {
                align_bounding_boxes: true,
                tolerance_nm: 250,
            },
        );
        assert!(aligned_args.contains(&"--strict".to_string()));
        assert!(!aligned_args.contains(&"--no-align".to_string()));
        assert_eq!(
            &aligned_args[aligned_args.len() - 4..],
            &["--tolerance", "250", "a.gtl", "b.gtl"]
        );
    }

    #[test]
    fn diff_png_args_carry_rendering_flags() {
        let args = gerber_diff_png_args(
            "a.gtl",
            "b.gtl",
            "out.png",
            &GerberDiffPngOptions {
                diff: GerberDiffOptions {
                    align_bounding_boxes: false,
                    tolerance_nm: 100,
                },
                dpi: 150,
                antialias: false,
                transparent: true,
            },
        );
        assert_eq!(
            args,
            vec![
                "gerber",
                "diff",
                "--format",
                "png",
                "--strict",
                "--no-align",
                "--tolerance",
                "100",
                "--dpi",
                "150",
                "--no-antialias",
                "--transparent",
                "--output",
                "out.png",
                "a.gtl",
                "b.gtl"
            ]
        );
    }

    #[test]
    fn convert_png_args_carry_size_color_and_viewport_flags() {
        let args = gerber_convert_png_args(
            "a.gtl",
            "out.png",
            &GerberPngOptions {
                dpi: 300,
                width_px: Some(800),
                height_px: Some(600),
                antialias: false,
                transparent: false,
                foreground: Some("#00FF00".into()),
                background: Some("#111111".into()),
                viewport: Some(GerberViewport {
                    units: GerberUnits::Mils,
                    origin_x: 10.5,
                    origin_y: 20.0,
                    width: 500.0,
                    height: 250.0,
                }),
            },
        );
        assert_eq!(
            args,
            vec![
                "gerber",
                "convert",
                "png",
                "--strict",
                "--output",
                "out.png",
                "--dpi",
                "300",
                "--width",
                "800",
                "--height",
                "600",
                "--no-antialias",
                "--foreground",
                "#00FF00",
                "--background",
                "#111111",
                "--units",
                "mils",
                "--origin-x",
                "10.5",
                "--origin-y",
                "-270",
                "--window-width",
                "500",
                "--window-height",
                "250",
                "a.gtl"
            ]
        );
    }

    #[test]
    fn convert_png_args_print_a_zero_lower_edge_without_a_sign() {
        let args = gerber_convert_png_args(
            "a.gtl",
            "out.png",
            &GerberPngOptions {
                dpi: 300,
                width_px: None,
                height_px: None,
                antialias: true,
                transparent: false,
                foreground: None,
                background: None,
                viewport: Some(GerberViewport {
                    units: GerberUnits::Mm,
                    origin_x: 0.0,
                    origin_y: -10.0,
                    width: 10.0,
                    height: 10.0,
                }),
            },
        );
        let flag = args.iter().position(|a| a == "--origin-y").unwrap();
        assert_eq!(args[flag + 1], "0");
    }

    #[test]
    fn deserializes_kicad11_gerber_info_oracles() {
        let f_cu: GerberInfo = serde_json::from_str(&fixture("info_f_cu_mm.json")).unwrap();
        assert_eq!(f_cu.file_type, "Gerber");
        assert_eq!(f_cu.units, "mm");
        assert_eq!(f_cu.item_count, 8);
        assert_eq!(f_cu.aperture_count, 3);
        assert!((f_cu.copper_area - 11.490486561200001).abs() < 1e-12);

        let inch: GerberInfo = serde_json::from_str(&fixture("info_f_cu_inch.json")).unwrap();
        assert_eq!(inch.units, "in");
        assert_eq!(GerberUnits::area_units_from_cli(&inch.units), "in^2");
        assert!((inch.copper_area - 0.017810289790439582).abs() < 1e-12);

        let drl: GerberInfo = serde_json::from_str(&fixture("info_drl_mm.json")).unwrap();
        assert_eq!(drl.file_type, "Excellon Drill");
        assert_eq!(drl.item_count, 4);
        assert_eq!(drl.aperture_count, 2);

        let empty: GerberInfo = serde_json::from_str(&fixture("info_empty_mm.json")).unwrap();
        assert_eq!(empty.item_count, 0);
        assert_eq!(empty.copper_area, 0.0);
    }

    #[test]
    fn deserializes_kicad11_gerber_diff_oracles() {
        let no_align: GerberDiff = serde_json::from_str(&fixture("diff_no_align.json")).unwrap();
        assert!((no_align.overlap.area - 11.490486561200001).abs() < 1e-12);
        assert!((no_align.additions.area - 2.6804175838).abs() < 1e-12);
        assert_eq!(no_align.removals.area, 0.0);
        assert!(!no_align.within_threshold);

        let aligned: GerberDiff = serde_json::from_str(&fixture("diff_aligned.json")).unwrap();
        assert_eq!(aligned.overlap.area, 0.0);
        assert!((aligned.removals.area - 11.490486561200001).abs() < 1e-12);

        let identical: GerberDiff = serde_json::from_str(&fixture("diff_identical.json")).unwrap();
        assert_eq!(identical.additions.area, 0.0);
        assert_eq!(identical.removals.area, 0.0);
        assert!(identical.within_threshold);

        let empty_vs_nonempty: GerberDiff =
            serde_json::from_str(&fixture("diff_empty_vs_nonempty.json")).unwrap();
        assert_eq!(empty_vs_nonempty.reference.area, 0.0);
        assert!((empty_vs_nonempty.additions.area - 11.490486561200001).abs() < 1e-12);
        assert_eq!(empty_vs_nonempty.total_diff_percent, 0.0);
        assert!(empty_vs_nonempty.within_threshold);
    }

    #[test]
    fn kicad_11_version_check_accepts_11_plus_only() {
        assert!(!is_kicad_11_or_later("10.0.9"));
        assert!(!is_kicad_11_or_later("10.99.0"));
        assert!(!is_kicad_11_or_later(""));
        // Matches `parse_kicad_version`: KiCad emits `major.minor.patch` (even on 11.0.0-rc1).
        assert!(!is_kicad_11_or_later("11.0.0-rc1"));
        assert!(is_kicad_11_or_later("11.0.0"));
        assert!(is_kicad_11_or_later("12.1.0"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gerber_commands_use_an_isolated_kicad_config_home() {
        let dir = tempfile::tempdir().unwrap();
        let captured = dir.path().join("config_home.txt");
        let script = format!(
            "#!/bin/sh\nprintf '%s' \"${{KICAD_CONFIG_HOME:-}}\" > '{}'\ncat '{}'\n",
            captured.display(),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/gerber_kicad11/info_f_cu_mm.json")
                .display()
        );
        let cli = test_support::write_script(dir.path(), "kicad-cli", &script, "");
        let input = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/gerber_kicad11/board1-F_Cu.gtl");

        gerber_info(cli.to_str().unwrap(), &input, GerberUnits::Mm)
            .await
            .unwrap();

        let used = std::fs::read_to_string(&captured).unwrap();
        assert!(
            !used.is_empty(),
            "KICAD_CONFIG_HOME must be set for gerber commands"
        );
        assert!(
            !Path::new(&used).exists(),
            "temporary KICAD_CONFIG_HOME '{used}' should be removed after the command exits"
        );
    }
}
