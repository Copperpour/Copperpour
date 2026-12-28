"""Generate a KiCad-authored board whose solder mask to copper clearance DRC reports, with KiCad 10's pcbnew API.

One 0402 resistor on net A and a track on net B, 0.1 mm from the pads, whose mask
openings are the pads themselves. The project asks 0.2 mm.

KICAD_FOOTPRINT_DIR overrides the Linux default below (on macOS:
/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints).
"""
import os
import sys

import pcbnew

FOOTPRINTS = os.environ.get("KICAD_FOOTPRINT_DIR", "/usr/share/kicad/footprints")
mm = pcbnew.FromMM

path = os.path.join(sys.argv[1], "solder_mask_to_copper_kicad10.kicad_pcb")
# NewBoard loads a project at this path, so SaveBoard writes the .kicad_pro.
board = pcbnew.NewBoard(path)
board.SetCopperLayerCount(2)
settings = board.GetDesignSettings()
settings.m_SolderMaskExpansion = 0
settings.m_SolderMaskMinWidth = 0
settings.m_SolderMaskToCopperClearance = mm(0.2)

corners = [(0, 0), (20, 0), (20, 10), (0, 10)]
for (x1, y1), (x2, y2) in zip(corners, corners[1:] + corners[:1]):
    edge = pcbnew.PCB_SHAPE(board)
    edge.SetShape(pcbnew.SHAPE_T_SEGMENT)
    edge.SetStart(pcbnew.VECTOR2I(mm(x1), mm(y1)))
    edge.SetEnd(pcbnew.VECTOR2I(mm(x2), mm(y2)))
    edge.SetLayer(pcbnew.Edge_Cuts)
    edge.SetWidth(mm(0.05))
    board.Add(edge)

nets = {}
for name in ("A", "B"):
    nets[name] = pcbnew.NETINFO_ITEM(board, name)
    board.Add(nets[name])

resistor = pcbnew.FootprintLoad(
    os.path.join(FOOTPRINTS, "Resistor_SMD.pretty"), "R_0402_1005Metric"
)
resistor.SetReference("R1")
resistor.SetPosition(pcbnew.VECTOR2I(mm(10), mm(5)))
board.Add(resistor)
for pad in resistor.Pads():
    pad.SetNet(nets["A"])

width = mm(0.2)
top = min(pad.GetBoundingBox().GetTop() for pad in resistor.Pads())
y = top - mm(0.1) - width // 2
track = pcbnew.PCB_TRACK(board)
track.SetStart(pcbnew.VECTOR2I(mm(8), y))
track.SetEnd(pcbnew.VECTOR2I(mm(12), y))
track.SetWidth(width)
track.SetLayer(pcbnew.F_Cu)
track.SetNet(nets["B"])
board.Add(track)

pcbnew.SaveBoard(path, board)
