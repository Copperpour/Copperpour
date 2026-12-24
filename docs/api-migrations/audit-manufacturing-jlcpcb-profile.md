### `audit_manufacturing` measures the board against JLCPCB's 2-layer limits with `profile` (minor release)

`audit_manufacturing` takes an optional `profile`. With `profile: "jlcpcb_2layer"`
it also reads the saved board's holes, pads, outline and silkscreen and measures
them against JLCPCB's 2-layer, 1 oz limits. It reports overlapping holes,
hole-to-hole webs under 0.45 mm (0.2 mm between two vias), hole-to-edge webs under
0.275 mm (derived from two published tolerances; the page has no such limit),
solder-mask bridges under 0.10 mm (0.13 mm for black or white masks), and
silkscreen lines, text strokes and text heights under JLCPCB's minima.

The response gains a `profile` object with `id`, `source` (the capabilities page by
name, the date it was read and the document that links to it), `complete`,
`violation_count` and one `checks` entry per check. Each entry has its `status`
(`ran`, `partial` or `unavailable`), limit, `limit_source`, what it measured, and in
`not_measured` what it could not. `complete` is true only when every check `ran`;
`summary` says so when it is not. `sources` gains `custom_rules`, the `.kicad_dru`
read for rules that set the mask expansion. The profile's findings are appended to
`findings` with `category: "fab_profile"`, a `check` id and a `detail` object. The
bridge limit follows the mask colours in the board's stackup, or green when it names
none. `solder_mask_color` overrides the stackup on both sides, so `"Green"` on a
black board applies the 0.10 mm limit, not 0.13 mm. Leave it out only when the
stackup names the colour you will order. Pass that colour when the stackup's is
missing or wrong, or is a custom one such as `#000000FF`, which is otherwise taken
as green. A board without exactly two copper layers is refused as
`invalid_argument`, and so are a `fab_house` other than `jlcpcb` with `profile`, and
`solder_mask_color` without it. Without `profile`, the response is unchanged. See
[the profile's limits and sources](../JLCPCB_2_LAYER_PROFILE.md).
