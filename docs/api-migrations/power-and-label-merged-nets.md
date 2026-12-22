### Power-symbol and net-label writers report newly shorted nets in `merged_nets` (minor release)

`add_power_symbol`, `batch_add_power_symbol`, `add_schematic_net_label`, and
`batch_add_schematic_net_label` now compare the schematic's shorted net groups before
and after writing. When a call creates a new short between differently named nets or
adds another net name to an existing shorted group, the response includes a top-level
`merged_nets` array of sorted net-name lists (for example `[["GND", "SIG_A", "SIG_B"]]`).

When a write introduces no new merge — including when unrelated pre-existing shorts
already exist on the sheet — `merged_nets` is omitted. Existing callers that do not
inspect `merged_nets` need no changes.
