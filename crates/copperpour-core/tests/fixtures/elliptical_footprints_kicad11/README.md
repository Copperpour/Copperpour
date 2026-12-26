# Library footprints with ellipses, saved by KiCad 11

Footprints with KiCad 11's `fp_ellipse` and `fp_ellipse_arc` (#1910), which KiCad 10 does
not have.

## Provenance

`generate.py` writes the sources, with the header of
`../model-3d/outlines.pretty/rectangle-fab.kicad_mod`. KiCad 11.0.0-rc1
(`kicad/kicad:11.0.0-rc1` Docker image, Linux) then rewrote them:

```bash
python3 generate.py ../model-3d/outlines.pretty/rectangle-fab.kicad_mod in.pretty
kicad-cli fp upgrade --force --output out.pretty in.pretty
```

The committed footprints are KiCad's output, not edited by hand.

| File | sha256 (16) |
|---|---|
| `ellipse.kicad_mod` | `383202527c3567ae` |
| `ellipse_arcs.kicad_mod` | `adb2ef73ab9ff262` |

## Oracle

What KiCad 11.0.0-rc1 draws on each layer, with
`kicad-cli fp export svg --footprint <name> --layers <layer>`:

| Footprint | Layer | Drawn |
|---|---|---|
| `ellipse` | `F.CrtYd` | An ellipse of radii 3 and 1.5 mm |
| `ellipse` | `F.Fab` | A 4 x 2 mm rectangle, and an ellipse of radii 4 and 2 mm around it |
| `ellipse_arcs` | `F.CrtYd` | Nothing |
| `ellipse_arcs` | `B.CrtYd` | Two half ellipses of radii 3 and 1.5 mm, which close |
| `ellipse_arcs` | `F.Fab` | A 4 x 2 mm rectangle, and half an ellipse of radii 4 and 2 mm |

So both have a courtyard, and on neither is `F.Fab` a rectangle alone.
