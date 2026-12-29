//! KiCad 11's `kicad-cli <kind> downgrade`: a copy that an older KiCad opens.
//!
//! It always runs with `--force`, into a staging directory, so a feature that
//! the older format lacks costs no second run: the caller reads
//! [`DowngradedCopy::changes`] and decides whether the copy is published. Its
//! own `--dry-run` is not enough, as it exits 0 for a library that the export
//! then cannot read, and for a design that it cannot export at all.

use super::*;

/// One feature of the design that the older format does not have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DowngradeChange {
    /// `approximate` or `drop`, in KiCad's words.
    pub action: String,
    pub feature: String,
    pub count: u64,
    pub detail: String,
}

/// A copy that is not at its destination yet. Dropping it deletes it.
pub struct DowngradedCopy {
    _staging: tempfile::TempDir,
    pub path: PathBuf,
    pub changes: Vec<DowngradeChange>,
}

impl DowngradedCopy {
    /// Move the copy to `output`, where nothing may be yet.
    pub fn publish(self, output: &Path) -> std::io::Result<()> {
        if self.path.is_dir() {
            // On Unix a rename replaces an empty folder, so claim the name first.
            #[cfg(unix)]
            std::fs::create_dir(output)?;
            std::fs::rename(&self.path, output).inspect_err(|_| {
                #[cfg(unix)]
                let _ = std::fs::remove_dir(output);
            })
        } else {
            tempfile::TempPath::try_from_path(&self.path)?
                .persist_noclobber(output)
                .map_err(|failed| failed.error)
        }
    }
}

/// Convert `source` with `kicad-cli <kind> downgrade`, `kind` being `project`,
/// `pcb`, `sch`, `sym` or `fp`. The copy is staged beside `output`, or in the
/// system's temporary directory for a `dry_run`.
///
/// `source` has to be absolute: KiCad 11.0.0-rc1 writes an empty symbol library
/// for a relative path, and exits 0.
pub async fn downgrade_into_staging(
    cli: &str,
    kind: &str,
    source: &Path,
    output: &Path,
    target: &str,
    dry_run: bool,
) -> Result<DowngradedCopy> {
    let no_name = "output has no file name";
    let (staging, path) = if dry_run {
        let staging = tempfile::tempdir()?;
        let path = staging.path().join(output.file_name().context(no_name)?);
        (staging, path)
    } else {
        let staged = StagedSingleFile::prepare(output, "downgraded copy", no_name)?;
        (staged._staging, staged.path)
    };
    let (from, to) = (source.to_string_lossy(), path.to_string_lossy());
    let printed = run_cli(
        cli,
        &[
            kind,
            "downgrade",
            "--target",
            target,
            "--force",
            "-o",
            &to,
            &from,
        ],
        long_timeout(),
    )
    .await
    .map_err(|error| match error.downcast::<CliExitError>() {
        // A project is converted in its copy, so KiCad names that for a file it
        // cannot read.
        Ok(mut exit) if kind == "project" => {
            let project = source.parent().unwrap_or(source).to_string_lossy();
            exit.diagnostics = exit.diagnostics.replace(&*to, &project);
            exit.into()
        }
        Ok(exit) => exit.into(),
        Err(error) => error,
    })?;
    anyhow::ensure!(
        path.exists(),
        "kicad-cli reported success but wrote no copy"
    );
    Ok(DowngradedCopy {
        _staging: staging,
        path,
        changes: printed.lines().filter_map(parse_change).collect(),
    })
}

/// Read `  [drop] Pin-to-pad maps (1): No equivalent in the target.`, as
/// `COMPATIBILITY_REPORT::Print` writes it. A name can hold any text, so a line
/// that does not split is kept whole rather than lost.
fn parse_change(line: &str) -> Option<DowngradeChange> {
    let (action, rest) = line.strip_prefix("  [")?.split_once("] ")?;
    let split = rest.rmatch_indices("): ").find_map(|(end, close)| {
        let (feature, count) = rest[..end].rsplit_once(" (")?;
        Some((feature, count.parse().ok()?, &rest[end + close.len()..]))
    });
    let (feature, count, detail) = split.unwrap_or((rest, 1, ""));
    Some(DowngradeChange {
        action: action.into(),
        feature: feature.into(),
        count,
        detail: detail.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_the_report_is_a_change() {
        for (line, expected) in [
            (
                "  [approximate] Ellipse graphics (2): Approximated by a polygon.",
                Some((
                    "approximate",
                    "Ellipse graphics",
                    2,
                    "Approximated by a polygon.",
                )),
            ),
            (
                "  [drop] Custom DRC rule 'a (2): c' (1): Kept as a comment.",
                Some((
                    "drop",
                    "Custom DRC rule 'a (2): c'",
                    1,
                    "Kept as a comment.",
                )),
            ),
            (
                "  [drop] Something new",
                Some(("drop", "Something new", 1, "")),
            ),
            ("Downgraded symbol library", None),
        ] {
            let change = parse_change(line);
            let found = change
                .as_ref()
                .map(|c| (&*c.action, &*c.feature, c.count, &*c.detail));
            assert_eq!(found, expected, "{line}");
        }
    }
}
