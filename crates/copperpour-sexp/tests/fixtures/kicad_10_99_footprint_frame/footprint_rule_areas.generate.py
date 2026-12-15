"""Build footprint_rule_areas_kicad10.kicad_pcb with KiCad 10.0.8's pcbnew.

Four R_0805_2012Metric footprints, each owning a rule area (no tracks, no
vias, every copper layer): R1 at 0 deg and R2 at 90 deg on the front, R3 at
30 deg and R4 at -45 deg flipped to the back. KiCad 10 keeps a footprint
zone's outline in board coordinates, so the rectangle 2..5 x -0.5..0.5 mm in
the footprint's frame is placed here by hand.

Usage: python3 footprint_rule_areas.generate.py OUT.kicad_pcb
"""
import math
import sys

import pcbnew
b = pcbnew.BOARD()
lib = "/usr/share/kicad/footprints/Resistor_SMD.pretty"
def mm(v): return pcbnew.FromMM(v)
def fp(ref, x, y, rot, back):
    f = pcbnew.FootprintLoad(lib, "R_0805_2012Metric")
    f.SetReference(ref); b.Add(f)
    f.SetPosition(pcbnew.VECTOR2I(mm(x), mm(y))); f.SetOrientationDegrees(rot)
    if back: f.Flip(f.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
    z = pcbnew.ZONE(f); z.SetIsRuleArea(True); z.SetDoNotAllowVias(True); z.SetDoNotAllowTracks(True)
    z.SetLayerSet(pcbnew.LSET.AllCuMask())
    pts = [(2, -0.5), (5, -0.5), (5, 0.5), (2, 0.5)]
    a = math.radians(rot)
    ol = z.Outline(); ol.NewOutline()
    for lx, ly in pts:
        if back: lx = -lx
        X = x + lx * math.cos(a) + ly * math.sin(a); Y = y - lx * math.sin(a) + ly * math.cos(a)
        ol.Append(mm(X), mm(Y))
    f.Add(z)
fp("R1", 30, 30, 0, False)
fp("R2", 50, 30, 90, False)
fp("R3", 30, 50, 30, True)
fp("R4", 50, 50, -45, True)
r = pcbnew.PCB_SHAPE(b, pcbnew.SHAPE_T_RECT); r.SetLayer(pcbnew.Edge_Cuts)
r.SetStart(pcbnew.VECTOR2I(mm(20), mm(20))); r.SetEnd(pcbnew.VECTOR2I(mm(62), mm(62))); b.Add(r)
pcbnew.SaveBoard(sys.argv[1], b)
