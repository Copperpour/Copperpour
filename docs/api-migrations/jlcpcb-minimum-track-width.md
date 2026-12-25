### `audit_manufacturing` and `validate_for_manufacturing` use JLCPCB's published minimum track widths (minor release)

For `fab_house: "jlcpcb"`, the default, both tools compared the project's minimum
track width with 0.127 mm on every board, so they reported an error for boards JLCPCB
builds. They now use the 1 oz minimums on JLCPCB's capabilities page
(<https://jlcpcb.com/capabilities/pcb-capabilities>, read on 2026-12-25):

| Copper layers | Before | Now |
|---|---|---|
| 1 or 2 | 0.127 mm | 0.10 mm |
| more | 0.127 mm | 0.09 mm |

A board whose minimum track width is between the two no longer gets an error from
either tool, so `validate_for_manufacturing` can return `READY` for it. The tools
don't read the copper weight: JLCPCB needs wider tracks in 2 oz copper and heavier.
To keep a stricter limit, set it as the board's minimum track width in KiCad and run
DRC. The other fab houses' limits are unchanged.
