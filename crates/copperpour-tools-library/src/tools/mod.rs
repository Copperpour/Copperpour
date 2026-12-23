//! Library, symbol, footprint, pad, solder-margin, and 3D model tool modules.

pub(crate) mod footprint_delete;
pub mod footprint_editing;
pub mod footprint_field_placements;
pub mod footprint_graphics;
pub mod footprint_kicad10;
#[cfg(test)]
mod footprint_lib_root_tests;
pub mod footprint_metadata;
pub mod footprint_models;
pub mod footprint_rename;
pub mod footprint_rule_areas;
pub mod library;
pub mod library_footprint;
pub mod library_upgrade;
pub mod model_3d;
pub mod pad_primitives;
pub mod solder_margins;
pub mod symbol_copy;
pub mod symbol_derive;
pub mod symbol_editing;
pub mod symbol_fields;
pub mod symbol_graphics;
pub mod symbol_pins;
pub mod symbol_rename;

pub(crate) use copperpour_tool_api::tools::*;
