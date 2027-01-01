# `pad_settings_kicad10.kicad_pcb`

A four-layer board saved by KiCad 10.0.8 for issue #2193, read by
`an_update_names_the_settings_an_older_kicad_resets` to check how Copperpour parses pad
fabrication properties, zone connections, and teardrop settings from KiCad's board text.

## The board

Size: 8197 bytes. SHA-256:
`77728fd67191a0cdcadcd9a39b01dbd08e016128092db5bde130e3dec376e820`.

Footprint `J1` holds two round through-hole pads (1.7 mm, 1 mm drill, unused layers
removed, end layers not kept) surrounded by a filled `GND` zone on `In1.Cu`. Nothing in
the file was edited by hand.

| Pad | Net | Settings KiCad wrote | What it proves |
|---|---|---|---|
| `1` | none | empty `(zone_layer_connections)` | an empty zone connection list is not named as lost |
| `2` | `GND` | `(property pad_prop_heatsink)`, `(zone_layer_connections "In1.Cu")`, `(teardrops ...)` | pad fabrication property, inner-layer zone connections, and teardrop settings are parsed from KiCad's board text |

## Checked

Running `kicad-cli 10.0.8 pcb drc --refill-zones --save-board` produces a byte-identical
file. Running the same command with KiCad 10.0.6 produces the same pad lines; the only
difference in the file is one coordinate of the zone fill, by 1 nm.

## Regenerating it

Generated with KiCad 10.0.8's `pcbnew` Python module on Linux. KiCad assigns new UUIDs on
each run, and `an_update_names_the_settings_an_older_kicad_resets` names `J1`'s UUID, so
update the test if you regenerate the board.

```python
import sys, pcbnew
mm = pcbnew.FromMM
V = lambda x, y: pcbnew.VECTOR2I(mm(x), mm(y))
path = sys.argv[1]
b = pcbnew.NewBoard(path)
b.SetCopperLayerCount(4)
gnd = pcbnew.NETINFO_ITEM(b, "GND"); b.Add(gnd)
f = pcbnew.FOOTPRINT(b); f.SetReference("J1"); f.SetValue("Header"); f.SetPosition(V(100, 50)); b.Add(f)
for number, y in (("1", 50), ("2", 52.54)):
    p = pcbnew.PAD(f)
    p.SetNumber(number); p.SetAttribute(pcbnew.PAD_ATTRIB_PTH); p.SetLayerSet(pcbnew.LSET.AllCuMask())
    p.SetSize(V(1.7, 1.7)); p.SetDrillSize(V(1, 1)); p.SetPosition(V(100, y))
    p.SetRemoveUnconnected(True); p.SetKeepTopBottom(False)
    f.Add(p)
p.SetNet(gnd); p.SetProperty(pcbnew.PAD_PROP_HEATSINK); p.SetTeardropsEnabled(True)
z = pcbnew.ZONE(b); z.SetLayer(pcbnew.In1_Cu); z.SetNet(gnd)
o = z.Outline(); o.NewOutline()
for x, y in ((97, 47), (103, 47), (103, 56), (97, 56)):
    o.Append(mm(x), mm(y))
b.Add(z)
pcbnew.ZONE_FILLER(b).Fill(b.Zones())
pcbnew.SaveBoard(path, b)
print("pcbnew", pcbnew.Version())
```
