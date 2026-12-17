### New tool `set_footprint_rule_areas` in `library_maintenance`; `get_footprint_info` lists `rule_areas` (minor release)

Issue #105. `set_footprint_rule_areas` (in the `library_maintenance` toolset, since
`library` is at the 20-tool soft cap) authors, replaces, and deletes rule areas
(`(zone ... (keepout ...))`) in `.kicad_mod` library footprints while preserving pads,
graphics, copper zones, groups, and 3D models.

`get_footprint_info` now always includes a `rule_areas` array listing each rule-area
zone's `item_id` (when present), `name`, `layers`, `points`, `point_count`, keepout
flags, `hatch`, `hatch_pitch_mm`, and `priority` (plus `hole_count` or
`placement_enabled` when applicable, or `unreadable` if a zone outline cannot be parsed),
while keeping `has_courtyard` restricted to footprint graphic shapes. Copper zones
without `keepout` or `placement` are excluded.

#### Tool contract and usage

- Load with `load_toolset` (`name: "library_maintenance"`), or invoke directly when
  `call_tool_allow_writes = true`.
- `mode`: `"append"`, `"replace"`, or `"delete"`. Optional `item_id` targets one rule area
  from `get_footprint_info` in `"replace"` or `"delete"` mode (a 1-for-1 `"replace"`
  preserves that ID); un-targeted `"replace"`/`"delete"` affects all rule areas.
- Each entry in `rule_areas` accepts `layers` (canonical KiCad layer names or copper
  wildcards `*.Cu`, `*In.Cu`, `F&B.Cu`), either `points` or `rect` in footprint-local
  millimetres, optional `name`, `keepout_tracks` / `keepout_vias` / `keepout_pads`
  (default `true`), `keepout_copper_pours` / `keepout_footprints` (default `false`),
  `hatch` (`"none"`, `"edge"`, or `"full"`, default `"edge"`), `hatch_pitch_mm` (`0.1` to
  `2.0` mm, default `0.5`), and `priority` (`0` to `2147483647`, default `0`).
- Writes use a revision-checked atomic replacement in KiCad 10's keepout layout
  followed by post-write readback verification.

#### Refusals and recovery

All validation and file-read refusals occur before any write and leave disk untouched:

- `invalid_argument`: non-`.kicad_mod` extension, directory/non-regular file as
  `footprint_path`, `item_id` used with `append` or blank, empty/missing `rule_areas` in
  `append`/`replace`, non-empty `rule_areas` in `delete`, unknown layer, both or neither
  of `points`/`rect`, zero-area or degenerate geometry, invalid `hatch`/`hatch_pitch_mm`,
  negative/fractional `priority`, or NUL in `name`. Fix the flagged argument and retry.
- `file_not_found`: footprint file missing or access denied. Check the `.kicad_mod`
  path and read permissions.
- `malformed_file`: non-UTF-8 bytes, invalid S-expression (reason bounded), or non-
  `(footprint ...)` root (legacy `(module ...)` suggests `kicad-cli fp upgrade`).
- `stale_target`: `item_id` matches no rule area (including when it names a copper zone).
  Re-read `get_footprint_info` to obtain current IDs.
- `ambiguous_target`: `item_id` matches several rule areas. The error carries
  `target` and `candidates` naming each occurrence by name (when present) and
  byte offset. Fix the duplicate `item_id` in the file, or retry without
  `item_id` to replace/delete all rule areas.
- `conflict`: rule area referenced by a footprint `group` on `replace`/`delete`,
  lock directory unavailable, or concurrent external modification before write.
  Reload/ungroup as appropriate and retry.
- `invalid_write_target`: `footprint_path` is a symlink or non-regular write target. Point
  `footprint_path` at the real `.kicad_mod` file.
- `mutation_outcome_uncertain`: post-write readback failed or differed from what was
  written. Re-read with `get_footprint_info` before retrying.
