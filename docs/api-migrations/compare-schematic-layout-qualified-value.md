### `compare_schematic_layout` accepts a redundant variant Value override (patch release)

For `${R1:Value:Lite}`, callers can add or remove a `Lite` override equal to
R1's placed literal Value. This check requires the spelling `Value`, a single
root instance with the matching saved reference and no competing variant on
that instance. Unresolved expressions can still block comparison.
