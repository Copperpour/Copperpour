# One component with a secondary embedded alias

Copy [`../baseline/metadata.kicad_sch`](../baseline/metadata.kicad_sch) to a
scratch directory as `metadata.kicad_sch`, without a project file. Seed SHA-256:
`d2793d46984cfd0d70351f8a7eaea3876279d7b5da31ec3b372f06bf9f43b07d`.
The other seed is [`../../pin_location_mirror_kicad10.kicad_sch`](../../pin_location_mirror_kicad10.kicad_sch),
SHA-256 `e1e57c75c01c4678b10ca98d296fab337e1a89345fedee7b54c4c86bb89f0ff7`.

1. In `lib_symbols`, copy the embedded `Amplifier_Operational:LM358`
   definition after itself. Rename the copy to `LM358_1` and its children
   `LM358_1_1_1`, `LM358_1_2_1`, and `LM358_1_3_1`.
2. From the mirror seed, append the complete placed symbol at `(139.7 127 0)`
   with unit `2` and UUID `3aaaa6d0-0c8a-4106-9515-482a6ea7cab2`. Change the
   UUID to `eeaaa6d0-0c8a-4106-9515-482a6ea7cab2`, change both references from
   `U2` to `U1`, and add `(lib_name "LM358_1")` before `lib_id`. Keep the
   pin UUIDs, positions, flags, and `project ""` instance path as saved.
3. Add these labels, all at angle zero with
   `(effects (font (size 1.27 1.27)) (justify left bottom))`:

   | Label | Position | UUID |
   | --- | --- | --- |
   | `B_IN_P` | `132.08 124.46` | `bac10005-10e9-4f87-a6d5-8f77a14d1155` |
   | `B_IN_N` | `132.08 129.54` | `bac10006-10e9-4f87-a6d5-8f77a14d1155` |
   | `B_OUT` | `147.32 127` | `bac10007-10e9-4f87-a6d5-8f77a14d1155` |

Save with KiCad 10.0.8:

```sh
kicad-cli sch upgrade --force metadata.kicad_sch
sha256sum metadata.kicad_sch
```

Result SHA-256: `c32f767e954efe1d272a62fc0dcdd5cd3b3b48dbe1977054ebce268e6683ba31`.
On both KiCad 10.0.6 and 10.0.8, `kicad-cli sch export netlist --format
kicadxml -o result.xml metadata.kicad_sch` and the same command with
`--format kicadsexpr -o result.net` give U1 the primary definition from
unit A, whose UUID sorts first. The alias supplies only unit B's slot.
