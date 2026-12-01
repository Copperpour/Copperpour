# Parent sheet field shadows the project variable

Start with the [baseline sheet](../baseline/sparse.kicad_sch) and the [minimal
project seed](../../region_cleanup_kicad10/sparse/sparse.kicad_pro). Copy them as
`child.kicad_sch` and `sparse.kicad_pro`. Their SHA-256 values are in the
[fixture README](../README.md).

1. Use `create_schematic` to create the A4 parent `sparse.kicad_sch`. Use
   `add_hierarchical_sheet` to link `child.kicad_sch` as `Child` at `(50, 50)`
   mm, with size `(40, 25)` mm. This changes only the two saved instance paths
   in the child. The committed plain root freezes the generated UUIDs:
   `ff5f6b2a-3477-4aa0-ac3f-9a4f0ff6f419` for the root and
   `f5c24e5d-7402-4718-b472-1920a7c69f62` for the sheet placement. Use that
   root and the saved child to reproduce the exact bytes.
2. Copy the plain root and add this property to the `Child` sheet symbol:

   ```text
   (property "KIPRJMOD" "/sheet-shadow"
     (at 50 77.47 0)
     (show_name no)
     (do_not_autoplace no)
     (effects (font (size 1.27 1.27)) (justify left top) (hide yes))
   )
   ```

3. Keep the parent named `sparse.kicad_sch` and run
   `kicad-cli sch upgrade --force sparse.kicad_sch` and
   `kicad-cli sch upgrade --force child.kicad_sch` for each case. Both
   KiCad 10.0.6 and 10.0.8 wrote identical bytes. Store the two parents as
   `plain.kicad_sch` and `shadow.kicad_sch`; they use the same child and project.

```text
a643f58e9c9974bdcd8be550bb430f5413f73f4ec8f7b5958888c6975a6c66a9  plain.kicad_sch
d3fa16a8d79e1e914b3742733c2a40b55a5814518f5519e75efc955fe92b207f  shadow.kicad_sch
b94ea4f83755e242336719735e40c9a9247a09300255173bff1432fa5bd38d4c  child.kicad_sch
```

In the same working directory, copy each parent in turn as `sparse.kicad_sch`
beside `child.kicad_sch` and the minimal `sparse.kicad_pro`. Run the XML,
S-expression and BOM commands in the [fixture README](../README.md) on the
root. Each format gives the same Datasheet for R1:

| KiCad version | Plain parent | Hidden `KIPRJMOD` sheet field |
|---|---|---|
| 10.0.6 | `${KIPRJMOD}/fixture.pdf` | `/sheet-shadow/fixture.pdf` |
| 10.0.8 | `${KIPRJMOD}/fixture.pdf` | `/sheet-shadow/fixture.pdf` |

The served test copies the child to a renamed backup, then moves only R2's
Reference x-coordinate to `40.64` mm. The plain root permits comparison. With
the second root, the same comparison cannot prove R1's Datasheet unchanged.
