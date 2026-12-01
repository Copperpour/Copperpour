### The Specctra round trip accepts custom rules that bind only pads (minor release)

`export_specctra_dsn` used to refuse any board whose project had a
`.kicad_dru`. It now accepts a rules file when every rule in it:

- has only `annular_width`, `hole_size` or `silk_clearance` constraints;
- has no layer clause;
- has a condition made only of `A.Type == 'Pad'` and `A.Pad_Type == '<type>'`
  tests joined by `&&`.

Such a rule constrains a pad, its hole or the silkscreen near it. A route adds
tracks and vias and never adds, moves or resizes those items, so the router
doesn't need the rule. The typical case is a fab's minimums limited to pads: a
minimum ring on plated pads, a minimum non-plated hole, or silkscreen clearance
from pads. The condition is matched as text, not evaluated; spaces round names
and operators don't matter, and quoted values are compared as written.

Any other file is still refused as `handler_error`, and the reason now names
the first rule that disqualifies it:

- a constraint of another type;
- a layer clause;
- no condition, since the rule then binds vias too;
- a condition with a `B.` term, `||`, another property or another `A.Type`;
- a file that does not parse.

An accepted export lists the rules in a new `custom_rules_not_carried` array in
its response; it is empty when the project has no rules file. The reverse
manifest moves to schema 7 and gains `router_invariant_rules`
(`{"rules_sha256", "rules"}`). `plan_specctra_ses_import` and
`apply_specctra_ses` refuse the session as `handler_error` if the project's
rules file no longer has that hash, or is gone, before planning or opening a
commit. Export again after changing the rules. `apply_specctra_ses`'s candidate
DRC still runs every rule in the project's rules file.
