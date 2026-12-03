# drill_offset_kicad10: a footprint with native drill offsets

One footprint, written by KiCad's own footprint writer, whose three pads all
carry a pad-local drill offset — the `(drill … (offset x y))` clause KiCad
nests in the drill, moving the copper pad shape away from the hole (the
hole stays at the pad's position) —
(`create_footprint`'s and `edit_footprint_pad`'s
`drill_offset`, Copperpour #57). It is the parser and preservation oracle:
whatever the tools read from or write to these pads, a KiCad resave must
give the offsets back.

| Pad (in file order) | Pad | Drill | Offset `{x, y}` |
|---|---|---|---|
| 1 | `""` (np_thru_hole; KiCad clears an NPTH pad's number on load) | `(drill 0.8)` | `{0.1, 0.0}` |
| 2 | `"1"`, thru_hole oval, `(at -2.54 0 90)` | `(drill oval 0.6 1.6)` | `{0.15, -0.1}` |
| 3 | `"2"`, thru_hole circle | `(drill 0.8)` | `{0.1, 0.0}` |

Against the Copperpour-written source, KiCad's only changes are the
`generator` token, the pad UUIDs, and pad `3`'s number, which its NPTH
handling clears. Loading the fixture and saving it again changes only the
pad UUIDs; every drill offset comes back byte for byte.

## Provenance

| | |
|---|---|
| KiCad | 10.0.8, Linux (`pcbnew` Python) |
| How | `create_footprint` wrote the source (pad 1 with an oval drill and offset, pad 2 a round PTH offset, pad 3 a round NPTH offset), then `pcbnew.FootprintLoad` + `PCB_IO_KICAD_SEXPR.FootprintSave` resaved it; a second load+save round trip is byte-identical apart from the pad UUIDs |
| Written | 2026-11-30 |
| Line endings | LF, as KiCad wrote them |

| Fixture | SHA-256 (first 16) | Bytes |
|---|---|---|
| `drill_offset_kicad10.kicad_mod` | `8a34eb566b82370e` | 2265 |
| `drill_offset_kicad10.smd.kicad_mod` | `b093c816ab6c5605` | 2227 |

## SMD variant

`drill_offset_kicad10.smd.kicad_mod` is the same footprint with pad `"2"` made
SMD the way pcbnew's pad dialog does it, its shape offset kept (Copperpour
#1078). KiCad writes such a pad's offset under a drill with no size:

```text
	(pad "2" smd circle
		(at 0 0)
		(size 1.5 1.5)
		(drill
			(offset 0.1 0)
		)
		(layers "F.Cu" "F.Mask")
```

Against `drill_offset_kicad10.kicad_mod`, pad `"2"` changes from `thru_hole`
to `smd`, loses its `0.8` drill size, `*.Cu` `*.Mask` becomes `F.Cu` `F.Mask`,
and `(remove_unused_layers no)` goes. The other change is the four fields'
UUIDs, which KiCad gives new values on every load; pad UUIDs are kept. A
second load and save changes only those four UUIDs.

| | |
|---|---|
| KiCad | 10.0.8, Linux (`pcbnew` Python, `10.0.8-10.0.8~ubuntu26.04.1`) |
| How | `FootprintLoad` of `drill_offset_kicad10.kicad_mod` (keeping UUIDs); pad `"2"`: `SetAttribute(PAD_ATTRIB_SMD)`, layers `F.Cu` + `F.Mask`, `SetDrillSize(0, 0)`, offset untouched; `FootprintSave`. Unmodified KiCad output |
| Written | 2026-12-03 |
| Line endings | LF, as KiCad wrote them |

## Regenerating

```python
import pcbnew
io = pcbnew.PCB_IO_KICAD_SEXPR()
fp = pcbnew.FootprintLoad("<dir>/probe.pretty", "DRILL_OFFSET")
io.FootprintSave("drill_offset_kicad10.kicad_mod", fp)
```

where `probe.pretty/DRILL_OFFSET.kicad_mod` is the `create_footprint` output
with pads 1–3 as in the table above.

The SMD variant, from a `.pretty` directory holding the first fixture as
`DRILL_OFFSET.kicad_mod`:

```python
import pcbnew
io = pcbnew.PCB_IO_KICAD_SEXPR()
fp = io.FootprintLoad("<dir>/source.pretty", "DRILL_OFFSET", True)
pad = [p for p in fp.Pads() if p.GetNumber() == "2"][0]
pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
layers = pcbnew.LSET()
layers.AddLayer(pcbnew.F_Cu)
layers.AddLayer(pcbnew.F_Mask)
pad.SetLayerSet(layers)
pad.SetDrillSize(pcbnew.VECTOR2I(0, 0))
io.FootprintSave("<dir>/out.pretty", fp)
```

`out.pretty/DRILL_OFFSET.kicad_mod` is the fixture.
