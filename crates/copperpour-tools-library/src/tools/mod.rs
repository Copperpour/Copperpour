//! Library, symbol, footprint, pad, solder-margin, and 3D model tool modules.

#[cfg(test)]
mod elliptical_footprint_tests;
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

/// Every shape KiCad writes as a footprint's own graphic. The two ellipses
/// came with KiCad 11.
pub(crate) const FOOTPRINT_SHAPES: [&str; 8] = [
    "fp_line",
    "fp_rect",
    "fp_circle",
    "fp_arc",
    "fp_poly",
    "fp_curve",
    "fp_ellipse",
    "fp_ellipse_arc",
];
