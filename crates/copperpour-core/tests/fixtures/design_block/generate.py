"""Build this folder's boards with KiCad's pcbnew.

usage: python3 -I generate.py <new out folder>

board.kicad_pcb   a routed filter in the group "Filter", and a second filter's footprints
carried.kicad_pcb the filter's routing turned by 30 degrees and moved with pcbnew's own
                  Rotate and Move, the calls copyRuleAreaContents makes
"""
import os
import sys

import pcbnew

OUT = sys.argv[1]
ANCHOR, PLACE, TURN = (50, 50), (90, 60), 30
SYMBOLS = {"R": "00000000-0000-4000-8000-00000000000a", "C": "00000000-0000-4000-8000-00000000000b"}
SHEETS = {"1": "00000000-0000-4000-8000-000000000001", "2": "00000000-0000-4000-8000-000000000002"}


def mm(x, y):
    return pcbnew.VECTOR2I(pcbnew.FromMM(x), pcbnew.FromMM(y))


def net(board, name):
    found = board.FindNet(name)
    if not found:
        found = pcbnew.NETINFO_ITEM(board, name)
        board.Add(found)
    return found


def footprint(board, reference, value, x, y, angle, nets):
    part = pcbnew.FOOTPRINT(board)
    part.SetFPID(pcbnew.LIB_ID("Test", "Two_Pads"))
    part.SetReference(reference)
    part.SetValue(value)
    for number, side in (("1", -1), ("2", 1)):
        pad = pcbnew.PAD(part)
        pad.SetNumber(number)
        pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
        pad.SetShape(pcbnew.PAD_SHAPE_RECTANGLE)
        pad.SetSize(mm(0.6, 0.8))
        pad.SetLayerSet(pcbnew.PAD.SMDMask())
        pad.SetPosition(mm(side, 0))
        part.Add(pad)
    board.Add(part)
    part.SetPosition(mm(x, y))
    part.SetOrientationDegrees(angle)
    for number, name in zip("12", nets, strict=True):
        part.FindPadByNumber(number).SetNet(net(board, name))
    if reference[-1] in SHEETS and reference[0] in SYMBOLS:
        part.SetPath(pcbnew.KIID_PATH("/%s/%s" % (SHEETS[reference[-1]], SYMBOLS[reference[0]])))
    return part


def track(board, name, layer, points):
    item = pcbnew.PCB_ARC(board) if len(points) == 3 else pcbnew.PCB_TRACK(board)
    item.SetStart(mm(*points[0]))
    item.SetEnd(mm(*points[-1]))
    if len(points) == 3:
        item.SetMid(mm(*points[1]))
    item.SetWidth(pcbnew.FromMM(0.2))
    item.SetLayer(layer)
    item.SetNet(net(board, name))
    board.Add(item)
    return item


def via(board, name, x, y, last):
    item = pcbnew.PCB_VIA(board)
    item.SetPosition(mm(x, y))
    item.SetWidth(pcbnew.FromMM(0.6))
    item.SetDrill(pcbnew.FromMM(0.3))
    if last != pcbnew.B_Cu:
        item.SetViaType(pcbnew.VIATYPE_BLIND)
    item.SetLayerPair(pcbnew.F_Cu, last)
    item.SetNet(net(board, name))
    board.Add(item)
    return item


os.makedirs(OUT)
board = pcbnew.BOARD()
board.SetCopperLayerCount(4)
F, IN1, B = pcbnew.F_Cu, pcbnew.In1_Cu, pcbnew.B_Cu

# The filter: R1 to C1 on F.Cu, and over a blind via on In1.Cu to its output.
filter_parts = [
    footprint(board, "R1", "1k", 50, 50, 0, ["/A/IN", "/A/OUT"]),
    footprint(board, "C1", "100n", 54, 51, -90, ["/A/OUT", "GND"]),
]
routing = [
    track(board, "/A/OUT", F, [(51, 50), (54, 50)]),
    track(board, "/A/OUT", F, [(51, 50), (51.7071, 49.7071), (52, 49)]),
    via(board, "/A/OUT", 52, 49, IN1),
    track(board, "/A/OUT", IN1, [(52, 49), (52, 46)]),
    track(board, "GND", F, [(54, 52), (56, 52)]),
    via(board, "GND", 56, 52, B),
]
zone = pcbnew.ZONE(board)
zone.SetZoneName("filter_gnd")
zone.SetLayer(B)
zone.SetNet(net(board, "GND"))
zone.AddPolygon(pcbnew.VECTOR_VECTOR2I([mm(48, 46), mm(58, 46), mm(58, 54), mm(48, 54)]))
board.Add(zone)
line = pcbnew.PCB_SHAPE(board, pcbnew.SHAPE_T_SEGMENT)
line.SetStart(mm(48, 54))
line.SetEnd(mm(58, 54))
line.SetLayer(pcbnew.F_SilkS)
line.SetWidth(pcbnew.FromMM(0.15))
text = pcbnew.PCB_TEXT(board)
text.SetText("filter")
text.SetPosition(mm(53, 55))
text.SetLayer(pcbnew.F_SilkS)
for item in (line, text):
    board.Add(item)
drawn = routing + [zone, line, text]
group = pcbnew.PCB_GROUP(board)
group.SetName("Filter")
board.Add(group)
for item in filter_parts + drawn:
    group.AddItem(item)

# What feeds the filter, outside the group, and a track of no concern to it.
footprint(board, "J1", "in", 44, 50, 0, ["GND", "/A/IN"])
track(board, "/A/IN", F, [(45, 50), (49, 50)])
track(board, "/X", F, [(44, 70), (60, 70)])
# The second filter's footprints where a sync left them, and the track that feeds R2.
footprint(board, "R2", "1k", 90, 60, 30, ["/B/IN", "/B/OUT"])
footprint(board, "C2", "100n", 120, 80, 0, ["/B/OUT", "GND"])
track(board, "/B/IN", F, [(84, 63), (89.134, 60.5)])

pcbnew.ZONE_FILLER(board).Fill(board.Zones())
pcbnew.SaveBoard(os.path.join(OUT, "board.kicad_pcb"), board)

carried = pcbnew.BOARD()
carried.SetCopperLayerCount(4)
turn = pcbnew.EDA_ANGLE(TURN, pcbnew.DEGREES_T)
anchor = mm(*ANCHOR)
turned = pcbnew.VECTOR2I(anchor)
probe = pcbnew.PCB_TRACK(board)
probe.SetStart(anchor)
probe.Rotate(pcbnew.VECTOR2I(0, 0), turn)
offset = mm(*PLACE) - probe.GetStart()
for item in drawn:
    copy = item.Duplicate(False) if item is zone else item.Duplicate()
    copy = copy.Cast() if hasattr(copy, "Cast") else copy
    if item in routing or item is zone:
        copy.SetNet(net(carried, item.GetNetname().replace("/A/", "/B/")))
    copy.Rotate(pcbnew.VECTOR2I(0, 0), turn)
    copy.Move(offset)
    carried.Add(copy)
pcbnew.SaveBoard(os.path.join(OUT, "carried.kicad_pcb"), carried)
