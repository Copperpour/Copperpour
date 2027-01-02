### `check_schematic_page_fit` and `preview_block_order` measure non-default text pens and overbar offsets (minor release)

`check_schematic_page_fit` and `preview_block_order` used to stop with
`project_text_pen_not_measured` when `schematic.drawing.default_line_thickness` differed
from 6 mil (0.1524 mm), and with `project_overbar_offset_not_measured` when
`schematic.drawing.overbar_offset_ratio` differed from 1.23 on overbarred text.

Both tools now measure those settings as KiCad 10.0.9 plots them, so neither reason is
emitted anymore. For sheets with those project settings, `check_schematic_page_fit` can
change `fits` from `null` to `true` or `false` (and `preview_block_order` can accept
sheets it previously refused).

Observed KiCad 10.0.9 behavior:

- `default_line_thickness` affects plotted stroke width when text has neither an explicit
  thickness (`> 0`, or `(thickness * 10000).round() > 1` for plain sheet notes) nor
  `(bold yes)`. Non-pin text clamps stroke width to `0.25 * min(width, height)` (fields
  floor to the 0.0847 mm plot minimum before clamping, so tiny fields plot at
  `0.25 * min(width, height)`; labels, notes, text boxes, library graphic text and
  directive flags clamp first and floor after). Pin text and stacked pin numbers use the
  project pen without clamping.
- Plain pin lines and library symbol graphics with line width 0 plot at 0.1524 mm
  whatever `default_line_thickness` is. Both tools used the project's value before.
- `overbar_offset_ratio` accepts any finite JSON number without clamping, including
  negative values that draw the overbar below the baseline; non-numeric values fall back
  to 1.23. It applies to labels (without resizing global-label outlines, so an overbar can
  protrude past the outline), symbol fields, sheet fields and pins, directive-label
  fields, and unwrapped text boxes. Pin text ignores `overbar_offset_ratio` and always
  plots overbars at 1.23.
- An unwrapped `text_box` without a `(stroke (width ...))` clause uses a 0 mm border
  width for its legacy text margin, matching `(stroke (width 0))` in KiCad 10.0.9.

Other tools still measure text at the default 6 mil and 1.23, whatever the project sets.
They now also apply KiCad's 0.0847 mm minimum pen, which changes text with an explicit
thickness under 0.0847 mm and non-field text with `min(width, height) < 0.3388 mm`, and
include an overbar that protrudes past a global label's outline. Overlaps, scores, routes,
power symbol directions and field positions can differ slightly for such text. These
tools include:

- `check_schematic_overlaps`, `check_placement` and `compare_schematic_layout`
- `autoplace_schematic_fields`, and `add_schematic_component`, `batch_place_components`
  and `rotate_schematic_component` with `autoplace_fields: true`
- `connect_to_net`, `connect_pins`, `batch_connect_pins`, `add_schematic_connection` and
  `move_connected`
- `add_power_symbol`, `batch_add_power_symbol` and `apply_template`
- `plan_schematic_cleanup`, `apply_schematic_cleanup` and
  `exchange_schematic_wires_and_labels`
- `preview_block_placement`, and `preview_block_order` where it checks the candidate
  layout for overlaps

Decorated pins (`inverted`, `clock`, active-low, `non_logic`, and visible `no_connect`
pins) still report `pin_decoration_not_measured` when `default_line_thickness` differs
from 6 mil or `pin_symbol_size` differs from 25 mil. Reset those settings to the defaults
if you need decorated pins measured.

Arguments and response keys are unchanged. KiCad versions other than 10.0.9 were not
checked.
