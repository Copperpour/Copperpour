"""Build this folder's boards with KiCad 10.0.9's pcbnew.

usage: python3 -I generate.py <KiCad footprint library folder> <new out folder>

before.kicad_pcb  footprints that own rule areas, a filled copper zone or a (point ...)
after.kicad_pcb   before.kicad_pcb, loaded again, each footprint moved, turned or both
placed.kicad_pcb  the three library footprints added to an empty board on F.Cu
flipped.kicad_pcb the footprints of before.kicad_pcb with a (point ...), each flipped
"""
import os
import shutil
import sys

import pcbnew

ROOT, OUT = sys.argv[1:3]
TAG = ("Connector", "Tag-Connect_TC2030-IDC-NL_2x03_P1.27mm_Vertical")  # rule area
OSC = ("Oscillator", "Oscillator_SMD_SeikoEpson_TG2520SMN-xxx-xxxxxx-4Pin_2.5x2.0mm")  # off centre
DIP = ("Button_Switch_SMD", "SW_DIP_SPSTx01_Slide_Copal_CHS-01A_W5.08mm_P1.27mm_JPin")  # point
ZON = ("Zones", "FilledZone")  # made below
FILLED_ZONE = """(footprint "FilledZone" (version 20260206) (generator "generate") (layer "F.Cu")
  (property "Reference" "REF**" (at 0 -2 0) (layer "F.SilkS"))
  (property "Value" "FilledZone" (at 0 2 0) (layer "F.Fab"))
  (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu"))
  (zone (layer "F.Cu") (hatch edge 0.5) (connect_pads (clearance 0.2)) (min_thickness 0.2)
    (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.3))
    (polygon (pts (xy 2 -1) (arc (start 5 -1) (mid 6 0) (end 5 1)) (xy 2 1)))
    (filled_polygon (layer "F.Cu") (pts (xy 2.1 -0.9) (xy 4.9 -0.9) (xy 5.8 0) (xy 4.9 0.9) (xy 2.1 0.9)))))
"""

# reference: (part, (x, y, angle, layer) before, (x, y, angle) after)
BEFORE_AFTER = {
    "J1": (TAG, (30, 30, 0, "F.Cu"), (37.5, 21.25, 0)),  # move
    "Y1": (OSC, (50, 30, 30, "F.Cu"), (50, 30, 120)),  # turn
    "J2": (TAG, (70, 30, -45, "B.Cu"), (64, 41, 20)),  # both, on the back
    "S1": (DIP, (30, 60, 90, "F.Cu"), (33, 66, 90)),
    "S2": (DIP, (50, 60, 30, "B.Cu"), (50, 60, -90)),
    "S3": (DIP, (70, 60, 0, "F.Cu"), (75, 55, 17.5)),
    "R1": (ZON, (30, 90, 0, "F.Cu"), (42, 80, 40)),  # filled zone with an arc
    "R2": (ZON, (70, 90, 90, "F.Cu"), (70, 90, 90)),  # nothing changes
}
PLACED = {
    "J1": (TAG, (30, 30, 90, "F.Cu")),
    "Y1": (OSC, (50, 30, 30, "F.Cu")),
    "S1": (DIP, (30, 60, -45, "F.Cu")),
    "S2": (DIP, (50, 60, 0, "F.Cu")),
}


def mm(x, y):
    return pcbnew.VECTOR2I(pcbnew.FromMM(x), pcbnew.FromMM(y))


def add(board, reference, part, x, y, angle, layer):
    footprint = pcbnew.FootprintLoad(os.path.join(OUT if part is ZON else ROOT, part[0] + ".pretty"), part[1])
    footprint.SetFPID(pcbnew.LIB_ID(*part))
    footprint.SetReference(reference)
    board.Add(footprint)
    footprint.SetPosition(mm(x, y))
    if layer == "B.Cu":
        footprint.Flip(footprint.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
    footprint.SetOrientationDegrees(angle)


os.makedirs(os.path.join(OUT, "library"))
for library, entry in (TAG, OSC, DIP):
    shutil.copy(os.path.join(ROOT, library + ".pretty", entry + ".kicad_mod"), os.path.join(OUT, "library"))

# The text only feeds KiCad: "Fill All Zones" fills no zone a footprint owns.
zones = os.path.join(OUT, "Zones.pretty")
os.makedirs(zones)
with open(os.path.join(zones, "FilledZone.kicad_mod"), "w") as file:
    file.write(FILLED_ZONE)

board = pcbnew.BOARD()
for ref, (part, before, _) in BEFORE_AFTER.items():
    add(board, ref, part, *before)
pcbnew.SaveBoard(os.path.join(OUT, "before.kicad_pcb"), board)

board = pcbnew.LoadBoard(os.path.join(OUT, "before.kicad_pcb"))
for footprint in board.GetFootprints():
    x, y, angle = BEFORE_AFTER[footprint.GetReference()][2]
    footprint.SetPosition(mm(x, y))
    footprint.SetOrientationDegrees(angle)
pcbnew.SaveBoard(os.path.join(OUT, "after.kicad_pcb"), board)

board = pcbnew.BOARD()
for ref, (part, place) in PLACED.items():
    add(board, ref, part, *place)
pcbnew.SaveBoard(os.path.join(OUT, "placed.kicad_pcb"), board)

# Last: after board.Remove, this pcbnew loads no more footprints.
board = pcbnew.LoadBoard(os.path.join(OUT, "before.kicad_pcb"))
for footprint in list(board.GetFootprints()):
    if BEFORE_AFTER[footprint.GetReference()][0] is DIP:
        footprint.Flip(footprint.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
    else:
        board.Remove(footprint)
pcbnew.SaveBoard(os.path.join(OUT, "flipped.kicad_pcb"), board)
