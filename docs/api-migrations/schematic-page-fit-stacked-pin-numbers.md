### Schematic page-fit and overlap tools measure stacked pin numbers (minor release)

`check_schematic_page_fit`, `check_schematic_overlaps`, `check_placement`,
`compare_schematic_layout`, `autoplace_schematic_fields` and `preview_block_order` now
measure KiCad 10 stacked pin numbers, including both inline ranges and comma-separated
lists that KiCad wraps into multiple lines with braces when the text is wider than both
the pin and 1.27 mm (50 mil). Previously every bracketed pin number was reported as
`unsupported_stacked_pin_number`, leaving `fits` at `null` in `check_schematic_page_fit`
unless another finding already made it `false`, and flagging the symbol in
`pin_text_unresolved` for overlap and layout-score checks.

If this was the only gap, `fits` changes from `null` to `true` or `false`,
`pin_text_unresolved` clears, wire crossings or text overlaps through stacked pin numbers
are now reported, and `autoplace_schematic_fields` avoids placing fields over them. Check
`findings` for frame overflows and title-block intrusions from stacked pin lines and
braces, which can reach past the pin tip.

Keep checking `unmeasured` and `pin_text_unresolved`: `unsupported_stacked_pin_number`
remains for bracketed numbers with empty comma items, spaces, or a `~{`, `_{`, `^{` or
`}` without its partner, including markup around a comma in a list that wraps
(`[~{1,2}]`). In `check_schematic_page_fit` and `preview_block_order`, a number with `~{`
is reported as `project_overbar_offset_not_measured` instead when the project's overbar
offset is not KiCad's default, and `project_text_pen_not_measured` applies when its line
thickness is not the default 6 mil. The other four tools measure stacked pin numbers as
they do all pin text, at the default thickness whatever the project sets, so with a
thicker line check a KiCad plot before relying on a narrow clearance. The arguments and
response keys are unchanged.
