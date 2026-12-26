### `check_schematic_overlaps` and `check_placement` follow the project's text ratios (minor release)

Both checks placed labels and pin text at KiCad's default spacing. They now use the
owning project's `text_offset_ratio` and `label_size_ratio` (Schematic Setup >
Formatting). In a project that changes them, overlaps involving labels, pin names or pin
numbers can appear or disappear, and their reported bounds move.

The new `text_ratios` object gives the `text_offset_ratio` and `label_size_ratio` used and
their `source`:

- `project`: read from the file named in `project`.
- `kicad_defaults`: the sheet has no project.
- `assumed_defaults`: the project could not be determined or read; `reason` is
  `unresolved_project_owner` or `unreadable_project`. Fix the project and run the check
  again before relying on overlaps of labels or pin text.

Arguments are unchanged. Text is still measured at KiCad's default line thickness, and
`compare_schematic_layout` and the tools that place or route items still use
the default ratios.
