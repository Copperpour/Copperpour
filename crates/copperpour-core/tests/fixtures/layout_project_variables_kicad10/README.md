# Layout comparison with project-relative fields

Start with the two-resistor
[schematic seed](../layout_properties_kicad10/net-name/before/sparse.kicad_sch).
Keep the `sparse.kicad_sch` filename and make only these edits:

| Copy | Edit |
| --- | --- |
| `baseline` | Use `edit_schematic_component` to set placed R1's Datasheet to `${KIPRJMOD}/fixture.pdf`. |
| `candidate` | Start from `baseline`. Use `edit_schematic_component` to move only placed R2's Reference field from `(at 40.132 48.26 90)` to `(at 40.64 48.26 90)`. |
| `override-a` | Add the root entry below and set `text_variables.KIPRJMOD` to `/override-a`. Pair it with the resaved `baseline` sheet. |
| `override-b` | Add the same root entry and set `text_variables.KIPRJMOD` to `/override-b`. Pair it with the same `baseline` bytes. |

Resave each schematic beside the unchanged
[minimal project seed](../region_cleanup_kicad10/sparse/sparse.kicad_pro)
with `kicad-cli sch upgrade --force sparse.kicad_sch`. KiCad 10.0.6 and
10.0.8 wrote identical bytes.

For each override project, copy that same minimal project seed. Add this
one-entry array under `schematic`:

```json
{
  "top_level_sheets": [
    {"filename": "sparse.kicad_sch", "name": "sparse", "uuid": "b7704a08-6d46-4716-b137-fec3fc7158cf"}
  ]
}
```

The root UUID is the one in both saved symbol instance paths. The sheet's own
`(uuid "fdb38389-e9e3-4ef3-b6d7-781665cc3145")` identifies the saved document.
The explicit root also lets the test give a renamed project sidecar a separate
root, so the sidecar's variables can differ without claiming the backup.
Both KiCad versions honor the 23-line project inputs. For the committed
fixtures, resave them with the KiCad 10.0.8 `pcbnew` Python module. It writes
101 lines per project, including defaults. Pass absolute paths and use the
same `sparse.kicad_pro` basename in two different directories:

```sh
python3 - /path/to/input/sparse.kicad_pro /path/to/output/sparse.kicad_pro <<'PY'
import sys
import pcbnew

settings = pcbnew.GetSettingsManager()
assert settings.LoadProject(sys.argv[1])
settings.SaveProjectCopy(sys.argv[2])
PY
```

Use the unmodified [owner project](../layout_properties_kicad10/base/sparse.kicad_pro)
beside `baseline` and `candidate` for the no-override comparison. Run each
export in the same working directory, swapping in that revision's files and
keeping the `sparse.kicad_sch` and `sparse.kicad_pro` filenames:

```sh
kicad-cli sch export netlist --format kicadxml -o result.xml sparse.kicad_sch
kicad-cli sch export netlist --format kicadsexpr -o result.net sparse.kicad_sch
kicad-cli sch export bom --fields Reference,Datasheet --labels Reference,Datasheet \
  --group-by '' -o result.csv sparse.kicad_sch
```

Seed and result SHA-256:

```text
0b2c6422cc7ee81669d531b818aecdea00e0a6c1669f025b82213d59fdcc2a66  ../layout_properties_kicad10/net-name/before/sparse.kicad_sch
398a897653b288fcbdeacbb8584aadf0420be1abe098c43e76ab6d7f96c5f0a8  ../region_cleanup_kicad10/sparse/sparse.kicad_pro
46823f1c871cce5ce82611a4397bb29d9f3e4da22d4e804934aaa600c15504a6  ../layout_properties_kicad10/base/sparse.kicad_pro
ae86b6c029f4d0bf0eb2bbcde98ee3a515b553a7c64aae740ca122343daf9d4f  baseline/sparse.kicad_sch
6c477c168281a91018fa1be8573834805171691f95e7f4b34271eadf3c2a64c8  candidate/sparse.kicad_sch
967a80076028a81eecaf91ede045368262eaf85991825ea28a540dc7dbc5268b  override-a/sparse.kicad_pro
0b9c48d89f0822d7b1ffe31bf1a4f0cc98b8aab99b8c748601f25614ddd40874  override-b/sparse.kicad_pro
```

On both versions, `baseline` and `candidate` exports match apart from dates.
R1's Datasheet stays `${KIPRJMOD}/fixture.pdf` with the owner project. It
exports as `/override-a/fixture.pdf` and `/override-b/fixture.pdf` with the
respective overrides in all three formats.

## Parent sheet field

The [parent-shadow fixtures](parent-shadow/README.md) keep the child and project
bytes identical. Both KiCad versions export `/sheet-shadow/fixture.pdf` for R1
when the parent sheet symbol has a hidden `KIPRJMOD` field.
