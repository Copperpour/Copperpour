//! Test modules for `pcb_board`, one per tool area.

mod active_layer_refusal_tests;
mod add_layer_copper_tests;
mod board_info_paper_tests;
mod board_info_source_tests;
mod board_layer_arg_tests;
mod board_revision_tests;
mod board_session_safety_tests;
mod board_size_tests;
mod board_text_coordinate_tests;
mod board_text_effects_tests;
mod board_write_gate_tests;
mod delete_graphics_tests;
mod layer_name_tests;
mod layers_block_tests;
mod mounting_hole_name_tests;
mod mounting_hole_tests;
mod net_count_tests;
mod open_document_ambiguity_tests;
mod outline_commit_tests;
mod rounded_outline_tests;
mod single_board_lookup_tests;
mod structured_error_kind_tests;
mod svg_logo_tests;
mod zone_net_format_tests;

use super::*;

use crate::mcp::protocol::CallToolResult;
use crate::tools::live_board::{self};
use crate::tools::ToolContext;
use crate::tools::{with_bound_board_ipc_classified, BoardBinding};
use copperpour_ipc::builders;
use copperpour_sexp::{parser::parse_sexp, writer::find_direct_child_blocks, SexpError};
use serde_json::json;
use std::path::Path;

use super::common::{close_of_block, entry_indent};
use super::graphics::{format_gr_poly, read_file_graphics};
use super::layers::board_layer_arg;
use super::mounting_hole::{
    format_npth_footprint, insert_mounting_hole_file, mounting_hole_lib_id, mounting_hole_pad,
    mounting_hole_text_offset, verify_mounting_hole_readback, MountingHoleSpec,
    MOUNTING_HOLE_NAMES,
};
use super::outline::{partition_edge_cuts_shapes, rounded_rectangle_outline, OutlinePrimitive};
use super::text::{gr_text_landed, GrTextEffects};
use super::write_gate::{board_lock_refusal_from, project_lock_refusal_from};
