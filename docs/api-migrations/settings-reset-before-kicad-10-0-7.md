### Live PCB edits report reset via and pad settings in `not_carried` (minor release)

Issues #2149 and #2193. On KiCad before 10.0.7, rewriting an existing via turned off its
`free` setting and rewriting a placed footprint reset its pads' teardrop settings,
fabrication property, and zone connections (the layers on which a zone keeps the copper
of a through-hole pad without unused layers) without telling the caller.
`transform_pcb_items` answered `mutation_outcome_uncertain` when those settings were the
only other change besides the move.

Every tool that updates existing vias or footprints on the live board now lets the call go
through and adds a `not_carried` array of strings to the reply (or appends to an existing
one), with one sentence per kind: the UUIDs of vias that lost their `free` setting, and
the pads (footprint reference and pad numbers) whose teardrop settings, fabrication
property, or zone connections were reset. Only vias and pads that actually had those
settings are named. Each entry names at most 50 vias, pads, or unchecked items and then
gives the number left out and the total. Tools with a dry run name them in dry runs too.
Error replies carry `not_carried` when the write stood (such as after a put-back in a
second commit) or when it is not known whether the write stood (KiCad's answer was late or
lost, or the rollback was not confirmed). When KiCad confirmed the rollback or refused the
write, nothing is named. If KiCad's board text cannot be read, `not_carried` says the
`free` or pad settings of the named vias and footprints could not be checked.
`transform_pcb_items` no longer answers `mutation_outcome_uncertain` when only these four
settings changed on an item it moved.

`update_footprints_from_library`, `repair_corrupted_footprints`, and
`update_pcb_from_schematic` when it replaces a footprint with another library footprint
take pads from the library, so they reset pad teardrop settings and clear pad zone
connections on KiCad 10.0.7 and newer too and name the pads in `not_carried` in both dry
run and apply; they take the fabrication property from the library, so it is not named as
lost there. Footprints that `update_pcb_from_schematic` only updates keep them on 10.0.7
and newer. No argument changed; the `plan_blocked` refusal for a via's own teardrop
settings (#2111) and everything else on KiCad 10.0.7 or newer are unchanged.

Read `not_carried` after live PCB edits. For a named via, KiCad may later change its net
to that of copper it touches; undo in KiCad or clear "Automatically update via nets" in
the via's properties. For pads that lost teardrops or a fabrication property, undo in
KiCad or set them again in the pad's properties (teardrop copper is usually gone). For
pads that lost zone connections, run `refill_zones` (or refill in KiCad) before DRC or
Gerber export; refilling restores zone connections but not the fabrication property. KiCad
10.0.7 or newer avoids these resets except for pads that those three tools take from the
library. Clients that require `not_carried` to be absent or its type unknown on tools that
never returned it before should accept an array of strings.
