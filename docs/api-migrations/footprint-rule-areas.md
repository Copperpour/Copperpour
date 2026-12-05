### Typed placement and the library refresh carry rule areas inside footprints (minor release)

`update_footprints_from_library`, `update_pcb_from_schematic`, `place_component`,
`place_component_array` and `duplicate_component` now carry a library footprint's rule
areas (`(zone …)` with `keepout` or `placement`): their layers, name, priority, outline
and holes, keepouts, placement rule and border hatching. A refresh that used to report
`conflict` with `footprint child 'zone' is not supported by typed library refresh` now
plans the footprint, and placement no longer lists the zone as left out.

The refresh plans a new change domain, `rule_areas`, when the library's rule areas differ
from the placed footprint's, including a rule area the board has and the library does
not, which the update removes, as KiCad's update does. Callers that list the domains
should expect the new value. A refresh reads the rule areas back after it applies, and
reports `mutation_outcome_uncertain` when KiCad does not hold the planned ones.

The refresh gives a rule area the copper layers the board has: KiCad keeps a rule area on
`*.Cu`, or on all 32 copper layers named, on the board's copper layers when it saves the
board. Placement sends every layer the library names, as KiCad holds a footprint it
placed itself until the board is saved. The settings KiCad saves for copper zones, which
a rule area has but does not use (`connect_pads`, `min_thickness`, `fill`), are not in
KiCad's API; a rule area built from it gets KiCad's defaults for them.

Still refused by the refresh and left out by placement, with the reason named: a copper
zone in a footprint, a rule area outline with arcs (two stock footprints have one), a
layer wildcard other than `*.Cu` and `*In.Cu`, and any other clause, such as `attr`. A
malformed rule area is refused with its index. Rerun a previous refresh dry run to obtain
a new plan revision.
