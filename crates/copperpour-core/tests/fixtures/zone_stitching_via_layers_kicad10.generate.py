"""Write the unfilled source of zone_stitching_via_layers_kicad10.kicad_pcb.

Run with KiCad's own Python (pcbnew 10.0), from this directory:

    /Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
        zone_stitching_via_layers_kicad10.generate.py OUT.kicad_pcb

A 4-layer board, 50 x 20 mm, with one GND zone on In1.Cu over x 0..30 and six
GND through vias (0.6 / 0.3 mm) at y = 10, one per way KiCad keeps or removes
a via's unconnected layers (see the README). Then fill and save it with
kicad-cli, which writes each via's `zone_layer_connections`:

    kicad-cli pcb drc --refill-zones --save-board --format json -o drc.json OUT.kicad_pcb
"""

import sys

import pcbnew

MM = pcbnew.FromMM
OUT = sys.argv[1]

board = pcbnew.BOARD()
board.SetCopperLayerCount(4)
layers = pcbnew.LSET.AllCuMask(4)
layers.AddLayer(pcbnew.Edge_Cuts)
board.SetEnabledLayers(layers)

edge = pcbnew.PCB_SHAPE(board, pcbnew.SHAPE_T_RECTANGLE)
edge.SetLayer(pcbnew.Edge_Cuts)
edge.SetStart(pcbnew.VECTOR2I(MM(0), MM(0)))
edge.SetEnd(pcbnew.VECTOR2I(MM(50), MM(20)))
edge.SetWidth(MM(0.05))
board.Add(edge)

gnd = pcbnew.NETINFO_ITEM(board, "GND")
board.Add(gnd)

zone = pcbnew.ZONE(board)
zone.SetLayer(pcbnew.In1_Cu)
zone.SetNet(gnd)
zone.SetZoneName("gnd_in1")
outline = zone.Outline()
outline.NewOutline()
for x, y in [(0, 0), (30, 0), (30, 20), (0, 20)]:
    outline.Append(MM(x), MM(y))
board.Add(zone)

# (x, unconnected-layer mode, a GND track on In2.Cu ending on it)
VIAS = [
    (5, pcbnew.UNCONNECTED_LAYER_MODE_KEEP_ALL, False),
    (10, pcbnew.UNCONNECTED_LAYER_MODE_REMOVE_ALL, False),
    (15, pcbnew.UNCONNECTED_LAYER_MODE_REMOVE_EXCEPT_START_AND_END, False),
    (20, pcbnew.UNCONNECTED_LAYER_MODE_START_END_ONLY, False),
    (25, pcbnew.UNCONNECTED_LAYER_MODE_REMOVE_ALL, True),
    (40, pcbnew.UNCONNECTED_LAYER_MODE_REMOVE_ALL, False),
]
for x, mode, track in VIAS:
    via = pcbnew.PCB_VIA(board)
    via.SetViaType(pcbnew.VIATYPE_THROUGH)
    via.SetLayerPair(pcbnew.F_Cu, pcbnew.B_Cu)
    via.SetPosition(pcbnew.VECTOR2I(MM(x), MM(10)))
    via.SetWidth(MM(0.6))
    via.SetDrill(MM(0.3))
    via.SetNet(gnd)
    via.Padstack().SetUnconnectedLayerMode(mode)
    board.Add(via)
    if track:
        t = pcbnew.PCB_TRACK(board)
        t.SetLayer(pcbnew.In2_Cu)
        t.SetStart(pcbnew.VECTOR2I(MM(x), MM(10)))
        t.SetEnd(pcbnew.VECTOR2I(MM(x), MM(15)))
        t.SetWidth(MM(0.2))
        t.SetNet(gnd)
        board.Add(t)

pcbnew.SaveBoard(OUT, board)
