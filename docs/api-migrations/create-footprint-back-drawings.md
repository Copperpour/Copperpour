### `create_footprint` uses back layers for back-only copper pads (patch release)

New back-only footprints place the optional silkscreen outline and pin-1 dot on
`B.SilkS` and the fabrication outline on `B.Fab`. The Reference and Value
fields are mirrored on `B.SilkS` and `B.Fab` respectively. The pad coordinates
stay as specified. Front-only and two-sided footprints still use front silk
and fab graphics and fields. `import_jlcpcb_part` uses the same generator, so
these changes also apply to its generated outlines and fields for back-only
pads.

Calls use the same arguments. Update downstream layer filters for newly
generated back-only footprints. With `create_footprint`, regenerate at a new
path or pass `replace_existing: true` to replace the complete footprint file.
Re-importing the same part with `import_jlcpcb_part` replaces its existing
footprint at the same path and applies the new layers to the generated artwork
and fields.
