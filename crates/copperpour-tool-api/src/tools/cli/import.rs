//! KiCad's importers for designs of other EDA programs (#1895). Only
//! `pcb import` and `sch import` write a report. Only `import`, new in KiCad
//! 11, writes the project file, without which every root sheet but the first
//! is lost.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    Board,
    Schematic,
}

impl ImportKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Board => "kicad_pcb",
            Self::Schematic => "kicad_sch",
        }
    }
}

/// Import `input` as the KiCad file `output` and return KiCad's report, which
/// it writes to `report`.
pub async fn import_with_report(
    cli: &str,
    kind: ImportKind,
    input: &Path,
    output: &Path,
    report: &Path,
) -> Result<serde_json::Value> {
    let command = match kind {
        ImportKind::Board => "pcb",
        ImportKind::Schematic => "sch",
    };
    let (input, output_arg) = (input.to_string_lossy(), output.to_string_lossy());
    let report_arg = report.to_string_lossy();
    let args = [
        command,
        "import",
        "--report-format",
        "json",
        "--report-file",
        &report_arg,
        "--output",
        &output_arg,
        &input,
    ];
    run_cli(cli, &args, long_timeout()).await?;
    verify_nonempty_file(output, "import").await?;
    let report = tokio::fs::read(report)
        .await
        .context("read KiCad's import report")?;
    serde_json::from_slice(&report).context("parse KiCad's import report")
}

/// Import `inputs`, at most one board and one schematic, as the new KiCad
/// project `project`. Needs KiCad 11.
pub async fn import_project(cli: &str, inputs: &[&Path], project: &Path) -> Result<()> {
    let project_arg = project.to_string_lossy();
    let inputs: Vec<_> = inputs.iter().map(|path| path.to_string_lossy()).collect();
    let mut args = vec!["import", "--output", &project_arg];
    args.extend(inputs.iter().map(AsRef::as_ref));
    run_cli(cli, &args, long_timeout()).await?;
    verify_nonempty_file(project, "import").await?;
    Ok(())
}
