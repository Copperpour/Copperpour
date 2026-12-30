### Via edits refuse on KiCad before 10.0.7 to keep teardrop settings (minor release)

Issue #2111. KiCad's IPC API carries a via's teardrop settings only from KiCad 10.0.7 on.
On older KiCad versions, `UpdateItems` replaces the whole via with KiCad's default
teardrop settings, and Copperpour previously reported success (or
`mutation_outcome_uncertain` from `transform_pcb_items`) without telling the caller.

Six tools now refuse with `plan_blocked` before sending any write when a via they would
update has teardrop settings that differ from KiCad's defaults, or when KiCad's live board
text cannot be read:

- `set_via_positions`, `set_routing_net`, `set_routing_lock`, `transform_pcb_items`, and
  `update_pcb_from_schematic` (in both dry run and apply).
- `move_via` (which has no dry run).

The whole call is refused even when only some of the target vias have non-default teardrop
settings. Vias with default settings, calls that do not write such a via, and KiCad 10.0.7
or newer are unchanged.

When `modify_trace` or `transform_pcb_items` undoes an unexpected KiCad net change by
putting affected copper back, that put-back still runs on KiCad before 10.0.7 so the via
does not stay on the wrong net. When the put-back is confirmed (`plan_blocked`), both
tools name any via whose teardrop settings were reset in `error.reasons` and the error
message. If the put-back cannot be confirmed, `modify_trace` answers `ipc_outcome_unknown`
without naming the vias, while `transform_pcb_items` answers `mutation_outcome_uncertain`
and may name them with "if the restoration took effect".

Callers hitting `plan_blocked` on KiCad before 10.0.7 can leave the named vias out of the
call, update to KiCad 10.0.7 or newer, or make the change in KiCad. After a confirmed
put-back, restore the named vias' teardrop settings in KiCad; after an unconfirmed one,
check the vias' teardrop settings in KiCad as well.
