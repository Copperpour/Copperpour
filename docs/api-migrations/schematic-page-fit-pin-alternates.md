### `check_schematic_page_fit` measures selected pin alternates (minor release)

Placed symbols selecting a library pin's `(alternate "<name>" <electrical_type>
<graphic_style>)` previously returned `fits: null` with `pin_alternate_not_measured`,
blocking page-fit checks on STM32 and other MCU schematics using pin alternates.

`check_schematic_page_fit` now resolves each selected pin alternate against the library
pin's definition and measures both its shown name (via `PinNameChoice::Alternate`) and
its alternate electrical type and graphic style (at the default 25 mil pin symbol size
and 6 mil line width). Undefined, ambiguous, or malformed alternates remain unmeasured
(`undefined_pin_alternate`, `ambiguous_pin_alternate`, `pin_alternate_not_measured`),
and decorated alternates with custom pin symbol sizes or line widths still report
`pin_decoration_not_measured`. Callers need no input changes.
