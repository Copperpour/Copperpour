### `check_bom_health` counts blank MPN and LCSC as missing (patch release)

A `U` reference whose `MPN` or `LCSC` property is empty or only whitespace now counts
as having no part number, so `missing_mpn` and its finding can rise for such parts. The
tool's description now says it checks missing values and footprints, and `U` references
with no `MPN` or `LCSC`; it no longer claims stock, lifecycle or distributor checks,
which it never performed.

No call change is needed. If a caller treats `missing_mpn` as a gate, expect more
findings for sheets that have blank part-number fields; fill them in or accept the count.
