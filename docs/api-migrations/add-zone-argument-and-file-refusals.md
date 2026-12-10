### `add_zone` refuses non-copper layers, invalid arguments, and unusable boards by kind (minor release)

`add_zone` and its alias `add_copper_pour` now validate copper-only layers, zone
arguments, and saved-board reads before writing or calling KiCad, returning typed
errors instead of generic `handler_error` or silently falling back to defaults:

- **Non-copper `layer`:** passing a non-copper board layer such as `F.SilkS` or
  `Edge.Cuts` now returns `invalid_argument` on `layer` before touching KiCad or the
  saved file. On a live board, an absent-layer refusal now lists only enabled copper
  layers. Pass an enabled copper layer such as `F.Cu`, `B.Cu`, or `In1.Cu`.
- **Zone numeric, metadata, and polygon arguments:** invalid `clearance` (negative,
  non-number, or outside KiCad's `±2147 mm` board range; `0` remains valid),
  `min_width` (`<= 0`, non-number, or out of range), `priority` (negative, fractional,
  non-number, or above `u32::MAX`), non-string `pad_connection` or `name`, out-of-range
  `points[i].x`/`points[i].y`, and zero-signed-area (collinear, coincident, or
  self-cancelling) `points` polygons now return `invalid_argument` naming the offending
  field. Correct the argument and retry.
- **Missing or malformed saved board (file fallback):** when no live KiCad holds the
  board, a missing `.kicad_pcb` now returns `file_not_found`, and a non-UTF-8 file,
  malformed S-expression, or non-`kicad_pcb` document returns `malformed_file` instead
  of `handler_error`, leaving the file untouched. Verify the board path or repair the
  saved board file before retrying.
