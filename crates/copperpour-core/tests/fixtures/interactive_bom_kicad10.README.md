# Two-sided board with one case of each kind of BOM part

`interactive_bom_kicad10.kicad_pcb` is behind the `export_interactive_bom` tests
(`crates/copperpour-tools-pcb/src/tools/interactive_bom/tests.rs` and
`crates/copperpour/tests/e2e_kicad.rs`).

| Part | What it is there for |
|---|---|
| `R2`, `R10` | 10k on the front, one line with `R3`, in natural order |
| `R3` | 10k on the back, turned by 30 degrees |
| `R4` | 10k marked Do Not Populate |
| `C1` | no courtyard, and a value that is HTML: `</td><script>alert(1)</script>` |
| `J1` | through-hole, turned by 90 degrees |
| `H1` | excluded from the BOM |

The resistors have the field `MPN`. The title is `Lamp <driver> & sensor`, and `F.SilkS`
has the name `Top/silk`, which KiCad turns into `Top_silk` in the name of a plot's file.

## Provenance

KiCad 10.0.8 on Linux:

```sh
python3 interactive_bom_kicad10.generate.py OUTDIR
```

The script writes the board's source and has `kicad-cli pcb upgrade --force` save it. Two
runs differ only in the UUIDs of the fields `Datasheet` and `Description`, which KiCad adds.
