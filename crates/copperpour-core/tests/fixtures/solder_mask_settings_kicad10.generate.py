"""Build the solder_mask_settings_kicad10 fixtures with KiCad's own pcbnew API.

Run with KiCad 10's Python:
  .../KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
      solder_mask_settings_kicad10.generate.py <output directory>

Both boards are the same 2-layer board with one 0402 resistor; only the
Board Setup > Solder Mask/Paste values differ.
"""
import os
import sys

import pcbnew

FOOTPRINTS = os.environ.get(
    "KICAD_FOOTPRINTS", "/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints"
)
mm = pcbnew.FromMM


def build(path, expansion, min_width, bridges):
    board = pcbnew.CreateEmptyBoard()
    board.SetCopperLayerCount(2)
    settings = board.GetDesignSettings()
    settings.m_SolderMaskExpansion = mm(expansion)
    settings.m_SolderMaskMinWidth = mm(min_width)
    settings.m_AllowSoldermaskBridgesInFPs = bridges
    corners = [(0, 0), (20, 0), (20, 10), (0, 10)]
    for (x1, y1), (x2, y2) in zip(corners, corners[1:] + corners[:1]):
        edge = pcbnew.PCB_SHAPE(board)
        edge.SetShape(pcbnew.SHAPE_T_SEGMENT)
        edge.SetStart(pcbnew.VECTOR2I(mm(x1), mm(y1)))
        edge.SetEnd(pcbnew.VECTOR2I(mm(x2), mm(y2)))
        edge.SetLayer(pcbnew.Edge_Cuts)
        edge.SetWidth(mm(0.05))
        board.Add(edge)
    resistor = pcbnew.FootprintLoad(
        os.path.join(FOOTPRINTS, "Resistor_SMD.pretty"), "R_0402_1005Metric"
    )
    resistor.SetReference("R1")
    resistor.SetPosition(pcbnew.VECTOR2I(mm(10), mm(5)))
    board.Add(resistor)
    board.Save(path)


out = sys.argv[1]
build(os.path.join(out, "solder_mask_settings_kicad10.kicad_pcb"), 0.05, 0.1, True)
build(os.path.join(out, "solder_mask_settings_zero_kicad10.kicad_pcb"), 0.0, 0.0, False)
