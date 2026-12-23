//! Title block and page/paper tools for the board.

use super::common::{block_tag, entry_indent};
use super::write_gate::{BoardWrite, attempt_ipc_write_in};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::opt_bool;
use crate::tools::paper_dimensions;
use crate::tools::title_block_args::{self, TitleBlockUpdate};
use crate::tools::{ToolContext, get_path, require_str};
use copperpour_sexp::{
    SexpError,
    parser::{SexpNode, parse_sexp},
    title_block::{self, TitleBlock},
    writer::{as_written_into, find_block_starts, find_direct_child_blocks, read_consistent},
};
use serde_json::json;
use std::path::Path;

use super::info::{paper_name, paper_size_mm};

/// What KiCad did with a title-block write.
enum TitleBlockIpcOutcome {
    /// A fresh read returned the intended block, `changed` from the one read
    /// before the write.
    Applied {
        after: Box<TitleBlock>,
        changed: Vec<&'static str>,
    },
    /// KiCad answered `AS_UNHANDLED`/`AS_UNIMPLEMENTED`: it predates 10.0.1.
    Unsupported { kicad_version: Option<String> },
    /// KiCad accepted the write, but a fresh read did not return the intended
    /// block, or failed.
    Uncertain { reason: String },
}

/// Merge `update` into the open board's title block. KiCad's handler replaces
/// all thirteen fields, so the block is read first and sent whole.
fn set_title_block_over_ipc(
    client: &copperpour_ipc::client::KiCadIpcClient,
    document: copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    update: &TitleBlockUpdate,
) -> anyhow::Result<TitleBlockIpcOutcome> {
    let before = client.get_title_block_in(document.clone())?;
    let intended = update.applied_to(&before);
    if intended == before {
        client.check_staged_read("set_board_title_block")?;
        return Ok(TitleBlockIpcOutcome::Applied {
            after: Box::new(before),
            changed: Vec::new(),
        });
    }
    if let Err(error) = client.set_title_block_in(document.clone(), &intended) {
        if copperpour_ipc::client::ApiStatusError::from_error(&error)
            .is_some_and(|status| status.is_unsupported())
        {
            return Ok(TitleBlockIpcOutcome::Unsupported {
                kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
            });
        }
        return Err(error);
    }
    Ok(match client.get_title_block_in(document) {
        Ok(after) if after == intended => TitleBlockIpcOutcome::Applied {
            changed: after.changed_from(&before),
            after: Box::new(after),
        },
        Ok(after) => TitleBlockIpcOutcome::Uncertain {
            reason: format!(
                "KiCad's title block reads back differing from the request in {}",
                after.changed_from(&intended).join(", ")
            ),
        },
        Err(error) => TitleBlockIpcOutcome::Uncertain {
            reason: format!("the title block could not be read back: {error:#}"),
        },
    })
}

pub(super) async fn handle_set_board_title_block(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "set_board_title_block";
    let board_path = get_path(args, "board")?;
    let update = match TitleBlockUpdate::from_arguments(args) {
        Ok(update) => update,
        Err(error) => return Ok(error),
    };

    let ipc_update = update.clone();
    let fallback_reason =
        match attempt_ipc_write_in(ctx, &board_path, "title block", move |c, d| {
            set_title_block_over_ipc(c, d, &ipc_update)
        })
        .await?
        {
            BoardWrite::Ipc(TitleBlockIpcOutcome::Applied { after, changed }) => {
                return Ok(CallToolResult::json(&json!({
                    "file": board_path.display().to_string(),
                    "title_block": title_block_args::to_json(&after),
                    "changed": changed,
                    "source": "ipc",
                    "saved": false,
                    // Nothing to undo or save when nothing changed.
                    "undo": (!changed.is_empty()).then_some(
                        "KiCad records no undo step for a title-block change. Save the board \
                         in KiCad to keep it."
                    )
                })));
            }
            BoardWrite::Ipc(TitleBlockIpcOutcome::Unsupported { kicad_version }) => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::UnsupportedCapability {
                        capability: OPERATION.to_string(),
                        kicad_version,
                    },
                    "The running KiCad does not handle SetTitleBlockInfo, which the PCB editor \
                 gained in KiCad 10.0.1. It may hold this board open, so the board file was \
                 not modified. Update KiCad, or set the title block in File > Page Settings.",
                ));
            }
            BoardWrite::Ipc(TitleBlockIpcOutcome::Uncertain { reason }) => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::MutationOutcomeUncertain {
                        operation: OPERATION.to_string(),
                        path: board_path.display().to_string(),
                        reason: reason.clone(),
                    },
                    format!(
                        "KiCad accepted the title-block write for '{}', but {reason}. Inspect the \
                     title block in KiCad (File > Page Settings) before retrying.",
                        board_path.display()
                    ),
                ));
            }
            BoardWrite::Refused(refusal) => return Ok(refusal),
            BoardWrite::File(reason) => reason,
        };

    let written = copperpour_sexp::transact_atomic(&board_path, |current| {
        let before = title_block::read(&parse_sexp(current)?)?;
        let intended = update.applied_to(&before);
        let next = if intended == before {
            current.to_string()
        } else {
            title_block::replace(current, &intended)?
        };
        Ok((next, (before, intended)))
    });
    let (before, intended) = match written {
        Ok(written) => written,
        Err(error @ SexpError::InvalidValue(_)) => {
            return Ok(title_block_args::unrepresentable(&board_path, &error));
        }
        Err(error) => return Err(error.into()),
    };
    if intended == before {
        return Ok(CallToolResult::json(&json!({
            "file": board_path.display().to_string(),
            "title_block": title_block_args::to_json(&before),
            "changed": [],
            "source": "file",
            "saved": true,
            "fallback_reason": fallback_reason.evidence(),
            "warning": fallback_reason.warning()
        })));
    }
    let after = match title_block_args::read_back(&board_path, &intended) {
        Ok(after) => after,
        Err(reason) => {
            return Ok(crate::tools::mutation_outcome_uncertain(
                &board_path,
                OPERATION,
                reason,
            ));
        }
    };

    Ok(CallToolResult::json(&json!({
        "file": board_path.display().to_string(),
        "title_block": title_block_args::to_json(&after),
        "changed": after.changed_from(&before),
        "source": "file",
        "saved": true,
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

/// The `(paper …)` token KiCad 10 writes for a named size
/// (`PAGE_INFO::Format`): the name quoted, then `portrait` when it is.
fn paper_token(size: &str, portrait: bool) -> String {
    if portrait {
        format!("(paper \"{size}\" portrait)")
    } else {
        format!("(paper \"{size}\")")
    }
}

/// Whether a parsed board's page is portrait. KiCad writes `portrait` after a
/// named size; a `User` one is portrait when it is taller than it is wide
/// (`PAGE_INFO::updatePortrait`).
pub(super) fn paper_is_portrait(tree: &SexpNode) -> bool {
    if let Some((width, height)) = paper_size_mm(tree) {
        return height > width;
    }
    tree.find("paper")
        .and_then(SexpNode::children)
        .is_some_and(|items| {
            items
                .iter()
                .skip(2)
                .any(|item| matches!(item, SexpNode::Atom(word) if word == "portrait"))
        })
}

/// `source` with its page set to `token`, or `None` when the board already
/// holds exactly that token.
///
/// The existing `(paper …)` node is replaced whole, whatever its form — named,
/// portrait, or `"User"` with dimensions — as is the `(page …)` a KiCad 5
/// board holds instead. A board with neither is A4 to KiCad, and gets the
/// token where KiCad writes it: directly after `(general …)`, or after the
/// last of the header nodes when there is no `(general …)`, on its own line,
/// indented as the board's other top-level nodes are.
fn with_paper(source: &str, token: &str) -> Result<Option<String>, SexpError> {
    let children = find_direct_child_blocks(source, "kicad_pcb");
    let tag = |&(start, end): &(usize, usize)| block_tag(&source[start..end]).unwrap_or_default();
    let mut out = source.to_string();

    if let Some(&(start, end)) = children
        .iter()
        .find(|child| matches!(tag(child), "paper" | "page"))
    {
        if source[start..end] == *token {
            return Ok(None);
        }
        out.replace_range(start..end, token);
        return Ok(Some(out));
    }

    let &(_, anchor_end) = children
        .iter()
        .find(|child| tag(child) == "general")
        .or_else(|| {
            children
                .iter()
                .rev()
                .find(|child| matches!(tag(child), "version" | "generator" | "generator_version"))
        })
        .ok_or_else(|| {
            SexpError::MissingNode("(general …) or (version …) in (kicad_pcb …)".into())
        })?;
    let indent = find_block_starts(source, "kicad_pcb")
        .first()
        .and_then(|&root| entry_indent(source, root))
        .unwrap_or_else(|| "\t".to_string());
    // On its own line in the board's line ending (#1513).
    out.insert_str(
        anchor_end,
        &as_written_into(&format!("\n{indent}{token}"), source),
    );
    Ok(Some(out))
}

/// The saved board after a page write, parsed; `Err` says how its page
/// differs from `size` in the requested orientation.
fn read_back_page(board_path: &Path, size: &str, portrait: bool) -> Result<SexpNode, String> {
    let source = read_consistent(board_path).map_err(|error| error.to_string())?;
    let tree = parse_sexp(&source).map_err(|error| error.to_string())?;
    let orientation = |portrait| if portrait { "portrait" } else { "landscape" };
    let (saved, saved_portrait) = (paper_name(&tree), paper_is_portrait(&tree));
    if saved != size || saved_portrait != portrait {
        return Err(format!(
            "the saved board's paper reads back as {saved} {}, not the requested {size} {}",
            orientation(saved_portrait),
            orientation(portrait)
        ));
    }
    Ok(tree)
}

pub(super) async fn handle_set_board_page(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "set_board_page";
    let board_path = get_path(args, "board")?;
    let size = match require_str(args, "size") {
        Ok(size) => size.to_string(),
        Err(refusal) => return Ok(refusal),
    };
    // `User` is not in the table: a custom size is not offered, as
    // set_schematic_page offers none.
    if let Err(refusal) = paper_dimensions(&size) {
        return Ok(refusal);
    }
    let portrait = match opt_bool(args, "portrait") {
        Ok(portrait) => portrait,
        Err(refusal) => return Ok(refusal),
    };

    // KiCad 10 has no command that sets a board's page, so the gate is asked
    // only whether KiCad holds this board: the closure sends nothing. Its own
    // refusals pass through, and only a board no live KiCad holds reaches the
    // file, which an open editor would overwrite on its next save.
    let fallback_reason = match attempt_ipc_write_in(
        ctx,
        &board_path,
        "page settings change",
        |_, _| Ok(()),
    )
    .await?
    {
        BoardWrite::Ipc(()) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::UnsupportedCapability {
                    capability: OPERATION.to_string(),
                    kicad_version: None,
                },
                format!(
                    "KiCad holds '{}' open, and KiCad 10 has no command that sets a \
                     board's page settings, so the board file was not modified: KiCad would \
                     overwrite the change on its next save. Set the paper in the PCB Editor \
                     (File > Page Settings), or close the board in KiCad and retry.",
                    board_path.display()
                ),
            ));
        }
        BoardWrite::Refused(refusal) => return Ok(refusal),
        BoardWrite::File(reason) => reason,
    };

    let token = paper_token(&size, portrait);
    // The unchanged board's tree when the file already holds `token`.
    let unchanged = copperpour_sexp::transact_atomic(&board_path, |current| {
        let before = parse_sexp(current)?;
        Ok(match with_paper(current, &token)? {
            Some(next) => (next, None),
            None => (current.to_string(), Some(before)),
        })
    });
    let unchanged = match unchanged {
        Ok(unchanged) => unchanged,
        Err(error) => return Err(error.into()),
    };
    let (tree, changed) = match unchanged {
        Some(tree) => (tree, false),
        None => {
            // Test seam: another program saving between the write and the
            // read-back.
            #[cfg(any(test, feature = "test-support"))]
            crate::tools::write_hook::run(&board_path);
            match read_back_page(&board_path, &size, portrait) {
                Ok(tree) => (tree, true),
                Err(reason) => {
                    return Ok(crate::tools::mutation_outcome_uncertain(
                        &board_path,
                        OPERATION,
                        reason,
                    ));
                }
            }
        }
    };

    Ok(CallToolResult::json(&json!({
        "file": board_path.display().to_string(),
        "paper": paper_name(&tree),
        "paper_size_mm": paper_size_mm(&tree).map(|(w, h)| json!({"width": w, "height": h})),
        "portrait": paper_is_portrait(&tree),
        "changed": changed,
        "source": "file",
        "saved": true,
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}
