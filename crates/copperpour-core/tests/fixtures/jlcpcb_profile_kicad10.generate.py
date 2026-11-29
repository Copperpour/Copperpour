"""Build jlcpcb_profile_kicad10.kicad_pcb with KiCad's own pcbnew API.

Run with KiCad 10's Python:
  .../KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
      jlcpcb_profile_kicad10.generate.py <out.kicad_pcb>
"""
import os
import sys

import pcbnew

FOOTPRINTS = os.environ.get(
    "KICAD_FOOTPRINTS", "/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints"
)
mm = pcbnew.FromMM


def at(x, y):
    return pcbnew.VECTOR2I(mm(x), mm(y))


board = pcbnew.CreateEmptyBoard()
board.SetCopperLayerCount(2)
board.GetDesignSettings().m_SolderMaskExpansion = mm(0.05)

# Outline 0..60 x 0..45 mm.
corners = [(0, 0), (60, 0), (60, 45), (0, 45)]
for (x1, y1), (x2, y2) in zip(corners, corners[1:] + corners[:1]):
    edge = pcbnew.PCB_SHAPE(board)
    edge.SetShape(pcbnew.SHAPE_T_SEGMENT)
    edge.SetStart(at(x1, y1))
    edge.SetEnd(at(x2, y2))
    edge.SetLayer(pcbnew.Edge_Cuts)
    edge.SetWidth(mm(0.05))
    board.Add(edge)


def place(library, name, reference, x, y, degrees=0.0):
    footprint = pcbnew.FootprintLoad(os.path.join(FOOTPRINTS, library + ".pretty"), name)
    footprint.SetReference(reference)
    footprint.SetPosition(at(x, y))
    footprint.SetOrientationDegrees(degrees)
    board.Add(footprint)
    return footprint


def own_nets(footprint):
    """Give every copper pad a net of its own, so DRC measures every pair."""
    for pad in footprint.Pads():
        if pad.GetAttribute() == pcbnew.PAD_ATTRIB_NPTH:
            continue
        net = pcbnew.NETINFO_ITEM(board, "%s_%s" % (footprint.GetReference(), pad.GetNumber()))
        board.Add(net)
        pad.SetNet(net)


# 0.4 mm pitch QFN: 0.2 mm copper gaps, 0.10 mm mask bridges at 0.05 mm expansion.
own_nets(place("Package_DFN_QFN", "QFN-60-1EP_7x7mm_P0.4mm_EP3.4x3.4mm", "U1", 15, 15))
own_nets(place("Package_DFN_QFN", "QFN-60-1EP_7x7mm_P0.4mm_EP3.4x3.4mm", "U2", 40, 15, 30))
# Two M3 holes 2 mm apart: 3.2 mm holes overlapping by 1.2 mm.
place("MountingHole", "MountingHole_3.2mm_M3", "H1", 50, 35)
place("MountingHole", "MountingHole_3.2mm_M3", "H2", 52, 35)
# Two M2 holes 2.5 mm apart: a 0.3 mm web.
place("MountingHole", "MountingHole_2.2mm_M2", "H3", 30, 38)
place("MountingHole", "MountingHole_2.2mm_M2", "H4", 32.5, 38)
# An M2 hole 1.3 mm from the right edge: a 0.2 mm web.
place("MountingHole", "MountingHole_2.2mm_M2", "H5", 58.7, 25)

# Two 0.3 mm via holes 0.45 mm apart: a 0.15 mm web.
for x in (5.0, 5.45):
    via = pcbnew.PCB_VIA(board)
    via.SetPosition(at(x, 40))
    via.SetWidth(mm(0.6))
    via.SetDrill(mm(0.3))
    board.Add(via)

# Silkscreen: one 0.12 mm and one 0.15 mm line, and 0.8 mm text with a 0.12 mm stroke.
for y, width in ((3, 0.12), (5, 0.15)):
    line = pcbnew.PCB_SHAPE(board)
    line.SetShape(pcbnew.SHAPE_T_SEGMENT)
    line.SetStart(at(25, y))
    line.SetEnd(at(45, y))
    line.SetLayer(pcbnew.F_SilkS)
    line.SetWidth(mm(width))
    board.Add(line)
text = pcbnew.PCB_TEXT(board)
text.SetText("LOW")
text.SetPosition(at(52, 4))
text.SetLayer(pcbnew.F_SilkS)
text.SetTextSize(pcbnew.VECTOR2I(mm(0.8), mm(0.8)))
text.SetTextThickness(mm(0.12))
board.Add(text)

board.Save(sys.argv[1])
