# Own-field body overlap fixture

The stock LM358 unit 2 in `component_fields_kicad10.kicad_sch` has clear Reference
and Value fields, even though their text runs touch the triangle's bounding box.
In `own_field_body_kicad10.kicad_sch`, the Reference `U1B` crosses the upper
slope of the triangle and the Value still clears the lower slope. Both results
can be seen in KiCad's SVG plots.

## Rebuild the fixture

Copy `component_fields_kicad10.kicad_sch` from this directory into a separate
directory with no `.kicad_pro` file. The seed's SHA-256 is
`80d57b769749c8b9828be52a09ad947e7a0aa55715e404805f80b70d688d9f54`.

In the copy, change only line 433, the Reference field position for U1 unit 2
(placed UUID `37dfbfbc-5926-4718-b154-59425486a365`), from `(at 139.7 96.52 0)`
to `(at 139.7 99.06 0)`. From the directory containing the copy, run:

```sh
kicad-cli sch upgrade --force component_fields_kicad10.kicad_sch
```

KiCad 10.0.8 and 10.0.6 produced identical bytes and normalized the standalone
project's instance names. Rename the resaved file to
`own_field_body_kicad10.kicad_sch`. The committed 10.0.8 output has SHA-256
`3605130d1d6e7298eb83e83ed963e1c258ef6d8822e36ef4c89a90b8444a9d63`.
