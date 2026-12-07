# Rule area fixture

`sparse.kicad_sch` is an Eeschema 10.0.8 save, byte for byte
`crates/copperpour-core/tests/fixtures/layout_properties_kicad10/area-dnp/sparse.kicad_sch`;
that directory's README says how it was made. It holds one schematic
`(rule_area …)`, which KiCad writes with no `(uuid …)` of its own: its only
UUID, `19fd901d-1fef-4757-84ca-8613c1908b96`, is on the `(polyline …)` that
draws it. It backs `kicad_rule_area_deletes_by_its_polyline_uuid` in
`src/command.rs`.
