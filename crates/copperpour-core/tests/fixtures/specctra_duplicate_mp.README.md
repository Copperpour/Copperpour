# Specctra fixture: two pads sharing a number

`specctra_duplicate_mp.kicad_pcb` is `specctra_two_resistors.kicad_pcb` with
KiCad's stock `Connector_JST:JST_SH_SM02B-SRSS-TB_1x02-1MP_P1.00mm_Horizontal`
added as J1 at (105, 60): pad 1 on VCC, pad 2 and both pads numbered `MP` on
GND (#338). It was built with KiCad 10.0.7's `pcbnew` Python and saved through
`pcbnew.SaveBoard`, so the serialization, pad UUIDs included, is KiCad's.

`specctra_duplicate_mp.native-kicad-10.dsn` is KiCad's
`pcbnew.ExportSpecctraDSN` of the saved board. Only the absolute output path in
the root `(pcb ...)` atom was normalized to `board.dsn`. KiCad names the two
pads `MP` and `MP@1`, in file order.

```python
# Usage: python3 -I make338.py <specctra_two_resistors.kicad_pcb> <out_dir>
import os, sys, pcbnew
src, out = sys.argv[1:3]
lib = "/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints/Connector_JST.pretty"
name = "JST_SH_SM02B-SRSS-TB_1x02-1MP_P1.00mm_Horizontal"
b = pcbnew.LoadBoard(src)
fp = pcbnew.FootprintLoad(lib, name)
fp.SetFPID(pcbnew.LIB_ID("Connector_JST", name))
fp.SetReference("J1")
fp.SetValue("SH 2P")
fp.SetPosition(pcbnew.VECTOR2I_MM(105, 60))
b.Add(fp)
nets = {"1": b.FindNet("VCC"), "2": b.FindNet("GND"), "MP": b.FindNet("GND")}
for pad in fp.Pads():
    pad.SetNet(nets[pad.GetNumber()])
path = os.path.join(out, "specctra_duplicate_mp.kicad_pcb")
pcbnew.SaveBoard(path, b)
pcbnew.ExportSpecctraDSN(pcbnew.LoadBoard(path),
                         os.path.join(out, "specctra_duplicate_mp.native-kicad-10.dsn"))
```

`specctra_duplicate_mp.freerouting-2.3.0.ses` is Freerouting 2.3.0's unedited
output for Copperpour's export of the board (`export_dsn` with the tests'
0.25 mm / 0.2 mm rules), which names the pads `J1-MP` and `J1-MP@1`. Freerouting
ran on Eclipse Temurin 25.0.5 with the `freerouting/freerouting` v2.3.0 release
jar (SHA-256
`3cf18d608437740bc497db6b8ef5888e2e60a08de0def20691d1bad0c0e0ee24`) and
reported 6 unrouted nets routed, 0 unrouted and 0 violations:

```text
java -Djava.awt.headless=true -jar freerouting-2.3.0.jar \
  -de specctra_duplicate_mp.dsn -do specctra_duplicate_mp.freerouting-2.3.0.ses -mp 20
```

| File | SHA-256 |
|---|---|
| `specctra_duplicate_mp.freerouting-2.3.0.ses` | `1188bec2c94e5796bb072338242a6e0515e359b178f9959fde4814de1dbe027b` |

## KiCad's names in another pad order (#386)

KiCad's Specctra export names a repeated pad number `MP`, `MP@1` in the order
it holds the pads in memory, not in the saved file's order: KiCad sorts the
pads when it saves. `specctra_duplicate_mp.native-kicad-10-reordered.dsn` is
KiCad 10.0.8's `pcbnew.ExportSpecctraDSN` of this board loaded with J1's two
`MP` pad blocks swapped in the file, so that KiCad held the pad at +1.8 mm
first. It names that pad `MP` and the one at -1.8 mm `MP@1`, the reverse of
Copperpour's UUID order. `pcbnew.SaveBoard` of that loaded board writes
`specctra_duplicate_mp.kicad_pcb` again, identical apart from the
`generator_version` line, so the IPC snapshot of that editor state is this
fixture. Only the absolute output path in the root `(pcb ...)` atom was
normalized to `board.dsn`; against the other native DSN, only `host_version`
and the two `MP` pin lines differ.

```python
# Usage: python3 -I export_reordered.py <board with J1's MP blocks swapped> <out.dsn>
import sys, pcbnew
board = pcbnew.LoadBoard(sys.argv[1])
pcbnew.ExportSpecctraDSN(board, sys.argv[2])
```

`specctra_duplicate_mp.native-kicad-10-reordered.freerouting-2.6.0.ses` is
Freerouting 2.6.0's unedited output for that DSN (release jar SHA-256
`a2929fe37767a71d119f52ac99a1615a9aa2b0538742fa514ddafd72a7785729`, OpenJDK
25.0.5). It reported 6 unrouted nets routed, 0 unrouted and 0 violations; the
session has 11 wires and no vias:

```text
java -Djava.awt.headless=true -jar freerouting-2.6.0.jar \
  -de specctra_duplicate_mp.native-kicad-10-reordered.dsn \
  -do specctra_duplicate_mp.native-kicad-10-reordered.freerouting-2.6.0.ses -mp 20
```

`specctra_duplicate_mp.native-kicad-10-reordered.applied.kicad_pcb` is KiCad
10.0.8's own import of that session into a copy of this board,
`pcbnew.ImportSpecctraSES` followed by `pcbnew.SaveBoard`, with 12 track
segments: the geometry, layer and net oracle for the served apply test. Real
`kicad-cli pcb drc` (10.0.8) reports 6 unconnected items before and 0 after,
and the same two `lib_footprint_issues` warnings on both.

## The same pads on different nets (#386)

`specctra_duplicate_mp_split_nets.kicad_pcb` and
`specctra_duplicate_mp_split_nets.native-kicad-10-reordered.dsn` come from the
same reordered editor state with the `MP` pad at +1.8 mm moved to VCC through
`pcbnew` (`pad.SetNet(board.FindNet("VCC"))`), then KiCad 10.0.8's
`ExportSpecctraDSN` of that state and `SaveBoard`. Against the files above, the
board differs only in that pad's net, and the DSN only in the VCC and GND pin
lists, where VCC lists `J1-MP` and GND `J1-MP@1`. The DSN's root atom was
normalized to `board.dsn`.

## Two pads of one number at one position (#386)

`specctra_duplicate_mp_stacked.kicad_pcb` is this board with the `MP` pad at
+1.8 mm moved onto the one at -1.8 mm through `pcbnew`
(`SetFPRelativePosition`) and saved by KiCad 10.0.8;
`specctra_duplicate_mp_stacked.native-kicad-10.dsn` is KiCad's
`ExportSpecctraDSN` of the saved board, root atom normalized. Against the
first fixtures, the board differs only in that pad's `(at ...)`, and the DSN
only in `host_version` and the `MP@1` pin's position. KiCad exports both pads
at one position; Copperpour's adoption refuses them as ambiguous.

| File | SHA-256 |
|---|---|
| `specctra_duplicate_mp.native-kicad-10-reordered.dsn` | `daeac89540896926cf6cb0a075941655120c874784b0d07531d6063cfb98fe16` |
| `specctra_duplicate_mp.native-kicad-10-reordered.freerouting-2.6.0.ses` | `7ea177381a557d55a5c85c8623cea6aee0db0a29581c359b3691c92506064c09` |
| `specctra_duplicate_mp_split_nets.kicad_pcb` | `a3451f933be7463a98dffb3b16e4a67e48450f21d022cbffffe0e425ab7f84a9` |
| `specctra_duplicate_mp_split_nets.native-kicad-10-reordered.dsn` | `8954ed7024d92e957612eaf8870a2a3d534611eb92d38db5a1ad2db62b4fdfc5` |
| `specctra_duplicate_mp_stacked.kicad_pcb` | `b9cfc8d6d9263843e40e6f1ec2eb05deefa88b540fe07463a5ac5011b96fb0aa` |
| `specctra_duplicate_mp_stacked.native-kicad-10.dsn` | `4e7e3e3dc0bf8d3365b7d451f29f27e93a7f35662bf1579e828349b0a55dce9e` |
