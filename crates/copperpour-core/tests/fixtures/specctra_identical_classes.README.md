# Identical net classes Specctra fixture

`specctra_identical_classes.kicad_pcb` and
`specctra_identical_classes.native-kicad-10.dsn` were written by KiCad 10.0.9 from
`specctra_identical_classes.generate.py`
([#1880](https://github.com/Copperpour/Copperpour/issues/1880)). Only each DSN's root
`(pcb ...)` design name was normalized to `board.dsn`. The script sets the net classes
through the `pcbnew` API in memory and does not save them.

| Class in the DSN | Nets | Track width | Clearance | Via |
|---|---|---|---|---|
| `kicad_default` | none | 0.2 mm | 0.2 mm | 0.6 / 0.3 mm |
| `GND` | `GND` | 0.2 mm | 0.2 mm | 0.6 / 0.3 mm |
| `PWR_LOGIC` | `VCC` | 0.2 mm | 0.2 mm | 0.6 / 0.3 mm |

KiCad writes one class per net class, also when their rules are equal, and writes
`kicad_default` even when no net is left in it. Copperpour groups nets by their rules,
so `GND` and `VCC` are one class there.

`specctra_identical_classes.other_via.native-kicad-10.dsn` is the same export with a
0.8 / 0.4 mm via in `GND` and `PWR_LOGIC`. KiCad still lists the Default class's
`"Via[0-1]_600:300_um"`, which no net uses, in the structure's `(via ...)`.

`specctra_identical_classes.other_via.native-kicad-10.freerouting-2.6.0.ses` is Freerouting
2.6.0's unedited session for that DSN (release jar SHA-256
`a2929fe37767a71d119f52ac99a1615a9aa2b0538742fa514ddafd72a7785729`, OpenJDK 25.0.5.1), with
the DSN copied to `board.dsn`:

```text
java -Djava.awt.headless=true -jar freerouting-2.6.0.jar \
  --gui.enabled=false --api_server.enabled=false \
  -de board.dsn -do board.ses -mp 5 -da
```

It routes every connection. Its `library_out` repeats the unused via, and its 2 vias are
both `"Via[0-1]_800:400_um"`
([#1918](https://github.com/Copperpour/Copperpour/issues/1918)). Freerouting 2.5.0
also repeats the unused via and routes only with the other one.

`specctra_identical_classes.other_via.native-kicad-10.applied.kicad_pcb` is KiCad 10.0.9's
own import of that session into `specctra_identical_classes.kicad_pcb`, with
`pcbnew.ImportSpecctraSES` and `pcbnew.SaveBoard`: 58 track segments and 2 vias of
0.8 / 0.4 mm. `kicad-cli pcb drc --severity-all` reports 18 unconnected items before the
import and 0 after it, and the same two `lib_footprint_issues` warnings on both.

The board adds eight stock `C_0603_1608Metric` capacitors to
`specctra_two_resistors.kicad_pcb`:

| References | Side | Footprint angles |
|---|---|---|
| C101 to C104 | front | 0, 90, 180, -90 |
| C105 to C108 | back | 0, 90, 180, -90 |

KiCad writes several images for them (`C_0603_1608Metric`, `C_0603_1608Metric::1`, and
so on). The images have the same pins and the same padstack, and differ only in how
their courtyard outlines are written. C108 is saved at -90 with its pads at 270, a
difference of a whole turn. KiCad 10.0.9 draws the rounded pad corners at the
pad's nominal size, with vertices outside the arc, as KiCad 11 does.

## Vias of fractional micrometre sizes

`specctra_identical_classes.fractional_via.native-kicad-10.dsn` is KiCad 10.0.9's export of
the same board with a 0.8004 / 0.4002 mm via in `GND` and `PWR_LOGIC` and a
0.6004 / 0.3002 mm one in the Default class, which no net uses, set in memory by
`specctra_identical_classes.fractional_via.generate.py`
([#1935](https://github.com/Copperpour/Copperpour/issues/1935)):

```text
python3 specctra_identical_classes.fractional_via.generate.py
python3 specctra_identical_classes.fractional_via.generate.py \
  specctra_identical_classes.fractional_via.native-kicad-10.freerouting-2.6.0.ses
```

KiCad names the vias `"Via[0-1]_800.4:400.2_um"` and `"Via[0-1]_600.4:300.2_um"` and
writes their diameters as `800.4` and `600.4`.

`specctra_identical_classes.fractional_via.native-kicad-10.freerouting-2.6.0.ses` is
Freerouting 2.6.0's unedited session for that DSN, run as above. Its `library_out` keeps
both names, with diameters `8004` and `6004` at resolution 10, and its 2 vias are
`"Via[0-1]_800.4:400.2_um"`. Freerouting 2.5.0 writes the names as
`"Via[0-1]_800:400_um"` and `"Via[0-1]_600:300_um"` instead and routes with the Default
class's via; the import refuses that session, whose padstacks the manifest does not name.

`specctra_identical_classes.fractional_via.native-kicad-10.applied.kicad_pcb` is KiCad
10.0.9's own import of the 2.6.0 session, by the script's second run: 57 track segments
and these 2 vias. Each run gives the items new UUIDs and another order.
`kicad-cli pcb drc --severity-all` reports 18 unconnected items before the import and 0
after it.

| Net | Position, mm | Diameter / drill, mm |
|---|---|---|
| `VCC` | (99.6799, 49.2684) | 0.8004 / 0.4002 |
| `GND` | (102.3136, 50.0) | 0.8004 / 0.4002 |

`specctra_identical_classes.odd_via.native-kicad-10.dsn` is the same export with a
0.8005 / 0.4002 mm via in `GND` and `PWR_LOGIC`, written by the script's `--odd` option,
and `specctra_identical_classes.odd_via.native-kicad-10.freerouting-2.6.0.ses` is
Freerouting 2.6.0's unedited session for it. Freerouting rounds a via's radius to its
0.1 um resolution, half a step up, so `800.5` comes back as `8006`. KiCad 10.0.9's own
import (the script with `--odd` and the session) places 57 track segments and 2 vias of
the session's 0.8006 / 0.4002 mm, at the positions above, with 0 unconnected items;
Copperpour places the class's 0.8005 mm.
