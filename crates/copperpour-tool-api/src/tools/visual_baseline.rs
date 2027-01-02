//! Stored renders that a later render of the same design is compared with.

use super::cli::publish_verified_bytes;
use crate::app_dirs::project_state_dir;
use crate::hex::sha256_hex;
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use anyhow::Context;
use copperpour_render::{PngDecodeSource, RENDERER_ID, Rendered, diff_pngs};
use copperpour_sexp::paths::display_path;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The widest picture the visual tools make, in pixels.
pub const MAX_VISUAL_WIDTH: u64 = 4096;

/// Drift above this percentage of changed pixels is reported as DRIFT.
const DRIFT_THRESHOLD_PCT: f64 = 2.0;

/// `<project>/.copperpour/baselines/<name>.png` plus a sibling json carrying
/// the facts a compare needs. The project directory is the design file's
/// parent — baselines belong to the design they describe.
pub struct VisualBaseline {
    design: PathBuf,
    pub png: PathBuf,
    pub meta: PathBuf,
}

/// What a baseline's json records.
pub struct BaselineFacts {
    /// Compare at this width, so pixel counts stay commensurable.
    pub width_px: u32,
    pub meta: Value,
}

impl VisualBaseline {
    pub fn new(design: &Path, name: &str) -> anyhow::Result<Self> {
        let project = design
            .parent()
            .context("the design's path has no parent directory")?;
        let dir = project_state_dir(project).join("baselines");
        Ok(Self {
            design: design.to_owned(),
            png: dir.join(format!("{name}.png")),
            meta: dir.join(format!("{name}.json")),
        })
    }

    /// Store `rendered`, drawn from `source`, and report what was stored. `facts`
    /// go into the json with those every baseline has.
    pub async fn store(
        &self,
        source: &[u8],
        rendered: &Rendered,
        mut facts: Value,
    ) -> anyhow::Result<Value> {
        let source_sha256 = sha256_hex(source);
        facts["source_sha256"] = json!(source_sha256);
        facts["width_px"] = json!(rendered.width_px);
        facts["height_px"] = json!(rendered.height_px);
        facts["renderer"] = json!(RENDERER_ID);
        let facts = format!("{}\n", serde_json::to_string_pretty(&facts)?);
        publish_verified_bytes(&self.png, &rendered.png, "visual baseline").await?;
        publish_verified_bytes(&self.meta, facts.as_bytes(), "visual baseline").await?;

        // Report what was stored by re-reading it — the write is not its own witness.
        let stored = std::fs::metadata(&self.png)?.len();
        Ok(json!({
            "baseline_png": self.png.display().to_string(),
            "baseline_meta": self.meta.display().to_string(),
            "png_bytes": stored,
            "width_px": rendered.width_px,
            "height_px": rendered.height_px,
            "source_sha256": source_sha256,
            "renderer": RENDERER_ID,
        }))
    }

    /// The stored facts, `None` without a baseline.
    pub fn facts(&self) -> anyhow::Result<Option<Result<BaselineFacts, CallToolResult>>> {
        if !self.png.exists() || !self.meta.exists() {
            return Ok(None);
        }
        let meta: Value = match serde_json::from_slice(&std::fs::read(&self.meta)?) {
            Ok(meta) => meta,
            Err(error) => return Ok(Some(Err(self.unusable_facts(error.to_string())))),
        };
        let width_px = meta["width_px"]
            .as_u64()
            .filter(|width| (1..=MAX_VISUAL_WIDTH).contains(width));
        Ok(Some(match width_px {
            Some(width_px) => Ok(BaselineFacts {
                width_px: width_px as u32,
                meta,
            }),
            None => Err(self.unusable_facts(format!(
                "expected width_px as an integer in 1..={MAX_VISUAL_WIDTH}"
            ))),
        }))
    }

    /// The refusal of a json the compare cannot use.
    pub fn unusable_facts(&self, reason: String) -> CallToolResult {
        let path = display_path(&self.meta);
        let message =
            format!("Cannot use baseline metadata at '{path}': {reason}. Re-set the baseline.");
        CallToolResult::error_kind(ToolErrorKind::MalformedFile { path, reason }, message)
    }

    /// Report how far `current`, a PNG drawn from `source` as `facts` say, is
    /// from the stored picture.
    pub fn compare(
        &self,
        facts: &BaselineFacts,
        source: &[u8],
        current: &[u8],
        operation: &str,
    ) -> anyhow::Result<Result<Value, CallToolResult>> {
        let baseline_png = std::fs::read(&self.png)?;
        let diff = match diff_pngs(&baseline_png, current) {
            Ok(diff) => diff,
            Err(error) if error.downcast_ref() == Some(&PngDecodeSource::Before) => {
                let path = display_path(&self.png);
                let reason = format!("{error:#}");
                let message = format!(
                    "Cannot decode stored baseline '{path}': {reason}. Re-set the baseline."
                );
                return Ok(Err(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile { path, reason },
                    message,
                )));
            }
            Err(error) => {
                return Ok(Err(visual_plan_blocked(
                    operation,
                    format!(
                        "Cannot compare the current render of '{}': {error:#}",
                        display_path(&self.design)
                    ),
                )));
            }
        };

        let renderer = &facts.meta["renderer"];
        let mut warnings = Vec::new();
        if *renderer != json!(RENDERER_ID) {
            warnings.push(format!(
                "baseline_stale_renderer: baseline was rendered by {renderer} but this binary \
                 renders with {RENDERER_ID} — pixel drift may be renderer drift; re-set the \
                 baseline to clear"
            ));
        }
        // The threshold judges change against the DRAWING, not the mostly-blank
        // page: a page-relative percentage under-reports by an order of
        // magnitude on a normal sheet.
        let status = if diff.changed_pct_of_content > DRIFT_THRESHOLD_PCT {
            "DRIFT"
        } else {
            "PASS"
        };
        Ok(Ok(json!({
            "status": status,
            "changed_pct_of_content": diff.changed_pct_of_content,
            "content_pixels": diff.content_pixels,
            "changed_pct_of_page": diff.changed_pct,
            "changed_pixels": diff.changed_pixels,
            "total_pixels": diff.total_pixels,
            "threshold_pct": DRIFT_THRESHOLD_PCT,
            "changed_bbox_px": diff.changed_bbox.map(|(x0, y0, x1, y1)| json!({
                "x_min": x0, "y_min": y0, "x_max": x1, "y_max": y1
            })),
            "source_changed_since_baseline": facts.meta["source_sha256"] != json!(sha256_hex(source)),
            "baseline_renderer": renderer,
            "warnings": warnings,
        })))
    }
}

/// The refusal of a picture that cannot be made or compared.
pub fn visual_plan_blocked(operation: &str, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons: vec![message.clone()],
        },
        message,
    )
}
