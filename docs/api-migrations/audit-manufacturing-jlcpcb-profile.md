### `audit_manufacturing` measures the board against JLCPCB's 2-layer limits with `profile` (minor release)

`audit_manufacturing` takes an optional `profile`. With `profile: "jlcpcb_2layer"`
it also reads the saved board's holes, pads, outline and silkscreen and measures
them against JLCPCB's published 2-layer, 1 oz limits. It reports overlapping holes,
hole-to-hole webs under 0.45 mm (0.2 mm between two vias), hole-to-edge webs under
0.275 mm, solder-mask bridges under 0.10 mm (0.13 mm for black or white masks), and
silkscreen lines, text strokes and text heights under JLCPCB's minima.

The response gains a `profile` object with `id`, `source` (the capabilities page
and the date it was read), `complete`, `violation_count` and one `checks` entry per
check. Each entry has its `status` (`ran` or `unavailable`), limit, `limit_source`
and what it measured. The profile's findings are appended to `findings` with
`category: "fab_profile"`, a `check` id and a `detail` object. Pass
`solder_mask_color` to choose the bridge limit when the board's stackup names no
colour. A board without exactly two copper layers is refused as
`invalid_argument`. Without `profile`, the response is unchanged. See
[the profile's limits and sources](../JLCPCB_2_LAYER_PROFILE.md).
