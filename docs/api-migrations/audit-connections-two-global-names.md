### `audit_connections` finds a pull-up under a net's other global name (minor release)

Issue #1986. With `schematic_scope: "hierarchy"`, and in `run_design_review`, a global net
was compared across sheets by one name per sheet. When the sheet with the resistor had two
global names on the net and called it by the other one, the pull-up was not found and the
pin was reported. Global names that share a net on any audited sheet now count as one net
on all of them. Local and hierarchical names still do not match across sheets.

New key: the file result, and each entry of `sheet_results`, lists in `global_net_aliases`
what else the sheet calls its global nets, as `[["AUX_SDA", "SDA"]]`: the name the other
lists use for a net, then another global name on it.
