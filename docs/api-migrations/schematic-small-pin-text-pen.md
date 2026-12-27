### Small pin names and numbers are measured at KiCad's pen width (patch release)

KiCad plots pin names and numbers at the project's line thickness, however small the
text. `check_schematic_page_fit`, `check_schematic_overlaps`, `check_placement`,
`compare_schematic_layout`, `autoplace_schematic_fields` and `preview_block_order`
assumed a thinner pen when the text was under four times that thickness (0.61 mm at the
default 6 mil). At 0.3 mm the measured ink was about 0.04 mm short on each edge.

`fits` can change from `true` to `false`, and overlaps and wire crossings can appear, for
small pin text that only just reaches the frame, the title block or another item. The
arguments and response keys are unchanged.
