"""Write zone_stitching_copper_graphics_kicad10.kicad_pcb.

Run with KiCad's own Python (pcbnew 10.0), from this directory:

    /Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
        zone_stitching_copper_graphics_kicad10.generate.py

It loads zone_stitching_kicad10.kicad_pcb, adds copper graphics and text on
the board and in one footprint (see the README), and saves the board with
pcbnew. Then refill and save it with kicad-cli, from this directory:

    kicad-cli pcb drc --refill-zones --save-board --format json -o drc.json \
        zone_stitching_copper_graphics_kicad10.kicad_pcb
"""

import os
import shutil
import tempfile

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE = os.path.join(HERE, "zone_stitching_kicad10.kicad_pcb")
TARGET = os.path.join(HERE, "zone_stitching_copper_graphics_kicad10.kicad_pcb")
MM = pcbnew.FromMM


def at(x, y):
    return pcbnew.VECTOR2I(MM(x), MM(y))


def shape(parent, kind, layer, width, filled=False):
    s = pcbnew.PCB_SHAPE(parent, kind)
    s.SetLayer(layer)
    s.SetWidth(MM(width))
    s.SetFilled(filled)
    return s


def text(parent, value, x, y, layer):
    t = pcbnew.PCB_TEXT(parent)
    t.SetText(value)
    t.SetPosition(at(x, y))
    t.SetLayer(layer)
    t.SetTextSize(pcbnew.VECTOR2I(MM(1), MM(1)))
    t.SetTextThickness(MM(0.15))
    return t


board = pcbnew.LoadBoard(SOURCE)
gnd = board.FindNet("GND")

# A filled SIG polygon on B.Cu, 0.1 mm wide: from across the B.Cu track the
# planner proposes from U2's GND pad on the source board (x 143.85..144.15,
# y 64.35..64.45), around that pad, to U2's SIG pad at (144, 68). Tied to a
# SIG pad, it is SIG copper to KiCad: copper that touches no pad takes the
# net of whatever copper later touches it.
square = shape(board, pcbnew.SHAPE_T_POLY, pcbnew.B_Cu, 0, filled=True)
square.SetPolyPoints(
    [
        at(144.15, 64.35),
        at(142.8, 64.35),
        at(142.8, 68.05),
        at(143.8, 68.05),
        at(143.8, 67.95),
        at(142.9, 67.95),
        at(142.9, 64.45),
        at(144.15, 64.45),
    ]
)
square.SetNet(board.FindNet("SIG"))
board.Add(square)

# An unfilled GND rectangle on F.Cu.
box = shape(board, pcbnew.SHAPE_T_RECTANGLE, pcbnew.F_Cu, 0.1)
box.SetStart(at(101, 51))
box.SetEnd(at(102, 52))
box.SetNet(gnd)
board.Add(box)

# A Bezier curve on F.Cu, and a line on F.SilkS.
curve = shape(board, pcbnew.SHAPE_T_BEZIER, pcbnew.F_Cu, 0.1)
curve.SetStart(at(102, 77))
curve.SetBezierC1(at(103, 78))
curve.SetBezierC2(at(104, 78))
curve.SetEnd(at(105, 77))
board.Add(curve)
silk = shape(board, pcbnew.SHAPE_T_SEGMENT, pcbnew.F_SilkS, 0.1)
silk.SetStart(at(101, 54))
silk.SetEnd(at(102, 54))
board.Add(silk)

# Text on F.Cu, and on F.SilkS.
board.Add(text(board, "LOGO", 140, 53, pcbnew.F_Cu))
board.Add(text(board, "silk", 140, 56, pcbnew.F_SilkS))

# LG1 at (110, 75), turned 90 degrees: a filled copper triangle on F.Cu with
# corners (0, 0), (1, 0) and (1, 1) in its own frame, a user text on B.Cu,
# its reference on B.Cu shown and its value on F.Cu hidden.
fp = pcbnew.FOOTPRINT(board)
fp.SetFPID(pcbnew.LIB_ID("Stitching", "Copper_Logo"))
fp.SetReference("LG1")
fp.SetValue("logo")
fp.Reference().SetLayer(pcbnew.B_Cu)
fp.Reference().SetVisible(True)
fp.Value().SetLayer(pcbnew.F_Cu)
fp.Value().SetVisible(False)
triangle = shape(fp, pcbnew.SHAPE_T_POLY, pcbnew.F_Cu, 0.1, filled=True)
triangle.SetPolyPoints([at(0, 0), at(1, 0), at(1, 1)])
fp.Add(triangle)
fp.Add(text(fp, "G", 0, 1.5, pcbnew.B_Cu))
fp.SetPosition(at(110, 75))
fp.SetOrientationDegrees(90)
board.Add(fp)

# SaveBoard also writes a default .kicad_pro beside the board: save in a
# scratch directory and copy only the board, as for the source board.
with tempfile.TemporaryDirectory() as scratch:
    saved = os.path.join(scratch, os.path.basename(TARGET))
    pcbnew.SaveBoard(saved, board)
    shutil.copyfile(saved, TARGET)
