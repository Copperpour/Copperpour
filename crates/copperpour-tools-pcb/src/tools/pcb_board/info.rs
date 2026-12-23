//! get_board_info and get_board_extents over the board-source seam. Both
//! report which source answered; a bound live-query failure is returned,
//! never replaced with saved state, and the file is the last save, so it can
//! disagree with an open editor's unsaved edits.

use super::page::paper_is_portrait;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::board_source::{self, BoardSource};
use crate::tools::{ToolContext, get_path};
use copperpour_ipc::client::ApiStatusError;
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use serde_json::json;

/// The board file, read and parsed — `None` when either fails. The paper
/// helpers take an already-parsed tree so every field of one
/// `get_board_info` answer comes from a single parse of the file.
///
/// The two failure modes are not the same answer: a board that parses and
/// carries no `(paper …)` really is A4, which is KiCad's default, while a board
/// we could not read tells us nothing. Returning `"A4"` for the second is the
/// "plausible answer rather than a failure" this change refuses elsewhere, so
/// `paper` reports `null` instead — and `paper_size_mm` with it.
fn parsed_board(board_path: &std::path::Path) -> Option<SexpNode> {
    let content = std::fs::read_to_string(board_path).ok()?;
    parse_sexp(&content).ok()
}

/// The paper size named in an already-parsed board tree — `"A4"` when there is
/// no `(paper …)` at all, which is KiCad's default.
pub(super) fn paper_name(tree: &SexpNode) -> String {
    tree.find("paper")
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("A4")
        .to_string()
}

/// The page dimensions in millimetres from an already-parsed tree, for sizes
/// whose name does not imply them (`(paper "User" 431.8 279.4)`). `None` for
/// named sizes and for an absent `(paper …)` — a named size is its own answer,
/// and a missing node has nothing to measure. Taking the tree rather than the
/// path keeps this on the caller's parse: the file branch of
/// `handle_get_board_info` already holds one, and re-reading here could race
/// the read that produced it.
pub(super) fn paper_size_mm(tree: &SexpNode) -> Option<(f64, f64)> {
    let paper = tree.find("paper")?;
    Some((paper.get_f64(2)?, paper.get_f64(3)?))
}

/// The page a board is drawn on, read the same way whichever source gave it.
struct BoardPage {
    paper: String,
    /// Width and height in millimetres of a custom `User` size.
    size_mm: Option<(f64, f64)>,
    portrait: bool,
}

impl BoardPage {
    fn saved(tree: &SexpNode) -> Self {
        Self {
            paper: paper_name(tree),
            size_mm: paper_size_mm(tree),
            portrait: paper_is_portrait(tree),
        }
    }

    /// The page KiCad holds, or `None` from a KiCad without the command
    /// (KiCad 10). Any other failure is the caller's to report (#468).
    fn live(
        client: &copperpour_ipc::client::KiCadIpcClient,
        document: copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    ) -> anyhow::Result<Option<Self>> {
        match client.get_page_settings_in(document) {
            Ok(page) => Ok(Some(Self {
                paper: page.paper.to_string(),
                size_mm: page.user_size.map(|size| (size.x, size.y)),
                portrait: page.portrait,
            })),
            Err(error)
                if ApiStatusError::from_error(&error)
                    .is_some_and(ApiStatusError::is_unsupported) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Report `page` in `body`: every field is null when no source could give it.
fn insert_page(body: &mut serde_json::Value, page: Option<&BoardPage>) {
    body["paper"] = json!(page.map(|page| &page.paper));
    body["paper_size_mm"] = json!(
        page.and_then(|page| page.size_mm)
            .map(|(width, height)| json!({"width": width, "height": height}))
    );
    body["portrait"] = json!(page.map(|page| page.portrait));
}

pub(super) async fn handle_get_board_info(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;

    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    // Share the readers' exact-board and freshness policy: a bound live query
    // failure must never become a successful saved snapshot (#468).
    let observation = board_source::read_board(
        ctx,
        &board_path,
        source,
        "board metadata",
        move |c, document| {
            Ok((
                c.get_title_block_in(document.clone())?,
                c.get_enabled_layers_in(document.clone())?,
                // Net 0 is KiCad's unconnected pseudo-net and GetNets returns it.
                // The tool description promises a count without it and the file
                // path already excludes it (copperpour_sexp::net::count_distinct_nets),
                // so a board with nothing wired must not read as one net.
                c.get_nets_in(document.clone())?
                    .iter()
                    .filter(|net| net.netcode != 0)
                    .count(),
                BoardPage::live(c, document)?,
            ))
        },
    )
    .await?;
    let saved = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Saved(why) => why,
        board_source::BoardRead::Live((title_block, enabled, nets, live_page)) => {
            let (page, page_source) = match live_page {
                Some(page) => (Some(page), board_source::FROM_IPC),
                // KiCad 10's API has no page settings, so the file answers.
                None => match parsed_board(&board_path) {
                    Some(tree) => (
                        Some(BoardPage::saved(&tree)),
                        board_source::FROM_SAVED_BOARD,
                    ),
                    None => (None, board_source::FROM_UNAVAILABLE),
                },
            };
            let mut body = json!({
                "file": board_path.display().to_string(),
                "title": title_block.title,
                "date": title_block.date,
                "revision": title_block.revision,
                "company": title_block.company,
                "layer_count": enabled.layers.len(),
                "copper_layer_count": enabled.copper_layer_count,
                "net_count": nets,
                "source": "ipc"
            });
            insert_page(&mut body, page.as_ref());
            board_source::provenance(
                &mut body,
                json!({
                    "metadata": board_source::FROM_IPC,
                    "paper": page_source,
                }),
                board_source::live_evidence(),
            );
            return Ok(CallToolResult::json(&body));
        }
    };

    // One read+parse feeds every field of the file answer. An unreadable or
    // unparseable file is a hard error here: unlike the paper fields, which
    // report null rather than guess A4 (see parsed_board), the rest of the
    // response has no honest answer at all.
    let tree = match parsed_board(&board_path) {
        Some(tree) => tree,
        None => anyhow::bail!("could not read or parse {}", board_path.display()),
    };

    let tb = tree.find("title_block");
    let title = tb
        .and_then(|t| t.find("title"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let date = tb
        .and_then(|t| t.find("date"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let rev = tb
        .and_then(|t| t.find("rev"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let company = tb
        .and_then(|t| t.find("company"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();

    // A layer is `(0 "F.Cu" signal)`, keyed by its ordinal rather than by a
    // tag, so find_all("") — which matches on the head — never matched one and
    // this was always 0. See copperpour_sexp::layers.
    let layer_count = copperpour_sexp::layers::layers(&tree).len();
    // Shared with validate_for_manufacturing and estimate_cost (#461).
    let copper_layer_count = copperpour_sexp::layers::copper_layer_count(&tree);

    // Not find_all("net"): that counts only direct children of (kicad_pcb …),
    // i.e. the top-level net table — which KiCad 10 does not write at all, so
    // every KiCad 10 board reported 0. Collect from wherever the nets actually
    // are and de-duplicate; see copperpour_sexp::net.
    let net_count = copperpour_sexp::net::count_distinct_nets(&tree);

    let mut body = json!({
        "file": board_path.display().to_string(),
        "title": title, "date": date, "revision": rev, "company": company,
        "layer_count": layer_count,
        "copper_layer_count": copper_layer_count,
        "net_count": net_count,
        "source": "file"
    });
    insert_page(&mut body, Some(&BoardPage::saved(&tree)));
    board_source::provenance(
        &mut body,
        json!({
            "metadata": board_source::FROM_SAVED_BOARD,
            "paper": board_source::FROM_SAVED_BOARD,
        }),
        saved.evidence(),
    );
    Ok(CallToolResult::json(&body))
}

pub(super) async fn handle_get_board_extents(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    // Addressed to the requested board, not the first open one: the seam binds
    // the exact document before the closure runs. A failure is no longer
    // swallowed into a silent file answer (#688); the seam decides whether the
    // saved file may stand in and says why.
    let observation = board_source::read_board(
        ctx,
        &board_path,
        source,
        "board extents",
        |client, document| client.get_board_bounds_in(document),
    )
    .await?;

    let live = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Saved(why) => return Ok(saved_board_extents(&board_path, &why)),
        board_source::BoardRead::Live(bounds) => bounds,
    };
    let item_count: usize = live.measured.values().sum();
    Ok(board_extents_body(
        live.extents.map(|e| (e.min.x, e.min.y, e.max.x, e.max.y)),
        BoardExtentsCounts {
            item_count,
            measured: json!(live.measured),
            unmeasured: json!({}),
            unavailable: live
                .unavailable
                .iter()
                .map(unavailable_item_class)
                .collect(),
            skipped: 0,
            shared_kiids: live.shared_kiid_count,
        },
        "ipc",
        board_source::FROM_IPC,
        board_source::live_evidence(),
    ))
}

/// What a `get_board_extents` answer counted, on either path.
struct BoardExtentsCounts {
    item_count: usize,
    measured: serde_json::Value,
    unmeasured: serde_json::Value,
    /// Classes a live read could not list; a saved read lists every item and
    /// names what it cannot measure in `unmeasured` instead.
    unavailable: Vec<serde_json::Value>,
    skipped: usize,
    shared_kiids: usize,
}

/// One class a live read could not measure, with the evidence for it: KiCad's
/// own refusal, or how many items it listed that this protocol cannot read.
pub fn unavailable_item_class(
    class: &copperpour_ipc::IpcUnavailableItemClass,
) -> serde_json::Value {
    match &class.reason {
        copperpour_ipc::UnavailableReason::Refused { status, message } => json!({
            "class": class.class,
            "reason": "refused",
            "kiapi_status": status,
            "message": message,
        }),
        copperpour_ipc::UnavailableReason::Undecodable { listed_count } => json!({
            "class": class.class,
            "reason": "undecodable",
            "listed_count": listed_count,
        }),
    }
}

/// One response shape for both sources. `bounds` is `None` only when nothing
/// was measured, and then every coordinate is `null` rather than a zero box
/// that reads as a board at the origin.
fn board_extents_body(
    bounds: Option<copperpour_sexp::bounds::Bbox>,
    counts: BoardExtentsCounts,
    legacy_source: &str,
    bounds_source: &str,
    evidence: serde_json::Value,
) -> CallToolResult {
    let (x_min, y_min, x_max, y_max) = match bounds {
        Some((x0, y0, x1, y1)) => (json!(x0), json!(y0), json!(x1), json!(y1)),
        None => (json!(null), json!(null), json!(null), json!(null)),
    };
    let mut body = json!({
        "x_min": x_min, "y_min": y_min,
        "x_max": x_max, "y_max": y_max,
        "width": bounds.map(|(x0, _, x1, _)| x1 - x0),
        "height": bounds.map(|(_, y0, _, y1)| y1 - y0),
        "item_count": counts.item_count,
        "measured_item_counts": counts.measured,
        "unmeasured_item_counts": counts.unmeasured,
        "unavailable_item_classes": counts.unavailable,
        "skipped_item_count": counts.skipped,
        "shared_kiid_count": counts.shared_kiids,
        "source": legacy_source,
    });
    board_source::provenance(&mut body, json!({ "bounds": bounds_source }), evidence);
    CallToolResult::json(&body)
}

/// The saved board, measured the way KiCad measures a live one
/// ([`copperpour_sexp::bounds`]), with what the file cannot be measured for named.
fn saved_board_extents(
    board_path: &std::path::Path,
    why: &board_source::SavedBoard,
) -> CallToolResult {
    let content = match std::fs::read_to_string(board_path) {
        Ok(content) => content,
        Err(error) => {
            let reason = error.to_string();
            let kind = if error.kind() == std::io::ErrorKind::NotFound {
                ToolErrorKind::file_not_found(board_path)
            } else {
                ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                }
            };
            return CallToolResult::error_kind(
                kind,
                format!(
                    "The board extents could not be read from '{}': {reason}.",
                    board_path.display()
                ),
            );
        }
    };
    let tree = match parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => {
            let reason = error.to_string();
            return CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "The board extents could not be read from '{}': {reason}.",
                    board_path.display()
                ),
            );
        }
    };
    let bounds = copperpour_sexp::bounds::board_item_bounds(&tree);
    board_extents_body(
        bounds.union(),
        BoardExtentsCounts {
            item_count: bounds.items.len(),
            measured: json!(bounds.measured()),
            unmeasured: json!(bounds.not_measured),
            unavailable: Vec::new(),
            skipped: bounds.skipped,
            shared_kiids: 0,
        },
        "file",
        board_source::FROM_SAVED_BOARD,
        why.evidence(),
    )
}
