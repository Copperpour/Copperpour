### `check_schematic_page_fit` ignores drawing sizes KiCad rejects (patch release)

KiCad uses its default when a project's `default_line_thickness` is outside 5 to 1000 mil
or its `pin_symbol_size` is outside 0 to 1000 mil. `check_schematic_page_fit` used the
saved number, so such a sheet could get `fits: null` with `project_text_pen_not_measured`
or `pin_decoration_not_measured`. It now measures with the default too and can return a
verdict. Arguments and response keys are unchanged, and callers need no change.
