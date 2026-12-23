### Moving a rule area no longer reports its unused settings as damage (patch release)

KiCad's API does not carry the copper zone settings of a rule area (its pad
connection and clearance, minimum thickness and fill settings), so KiCad resets
them to its defaults in every rule area an update sends back. A rule area does not
use them. Where they were not the defaults, two tools made the requested change and
then returned `mutation_outcome_uncertain`, naming `min_thickness`, `thermal_gap` or
`thermal_bridge_width`:

- `transform_pcb_items`, for a rule area of the board and for a footprint that owns
  one, such as many stock oscillators, antennas and connectors.
- `set_teardrop_settings`, for the pads of a footprint that owns one.

Both now report success. KiCad still resets the settings, which matters only if you
later turn the rule area into a copper zone. Any other change to a rule area, such as
its keepouts or its lock, is still `mutation_outcome_uncertain`. Arguments and
response fields do not change.
