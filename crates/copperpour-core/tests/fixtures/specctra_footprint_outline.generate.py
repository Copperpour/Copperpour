"""Generate the footprint-drawn outline fixtures with KiCad 10's pcbnew API.

usage: python3 specctra_footprint_outline.generate.py [SRC_DIR [OUT_DIR]]

SRC_DIR holds specctra_two_resistors.kicad_pcb and OUT_DIR receives the outputs;
both default to the directory of this script. Everything the footprints draw is
built here, with no stock footprint. The script prints the KiCad version it ran
on and fails on anything unexpected.

Three boards with a footprint that helps draw the outline, each with KiCad's own DSN
beside it: _outline, whose outline a footprint (TAB1) draws in part; _outline_half_um,
the same with TAB1 moved by whole nanometres until its upper end lies on a half
micrometre where the board's and the footprint's roundings to micrometres disagree; and
_outline_slot, whose own lines close and which carries a footprint (SLOT1) drawing a
slot. Then the boards named specctra_outline_<case>: one per shape kind KiCad chains
(rectangle, rounded rectangle, circle, polygon, Bezier curve), one with a hole of each
kind, one whose footprint draws four loops, one with two footprints turned and flipped,
one with two back-side footprints (a curve and rectangles at an odd and a right angle),
and the cases the Rust writer refuses or reads past (crossing loops, a self-crossing
outline, a cut-out along the outline, a stray line within KiCad's chaining epsilon, a
footprint loop whose pad's offset decides it is a cut-out, a pad shape or padstack the
cut-out test cannot read, text on Edge.Cuts, gaps at and inside KiCad's chaining
epsilon, and a footprint line too short to be a loop of its own that closes such a gap).
KiCad's DSN is written beside each board it exports one for, whether or not it builds an
outline from it (for a bow tie it draws the board's bounding box, or none).
"""
import os
import re
import subprocess
import sys
from decimal import ROUND_HALF_UP, Decimal
from pathlib import Path

import pcbnew

here = Path(__file__).resolve().parent
src_dir = Path(sys.argv[1]) if len(sys.argv) > 1 else here
out_dir = Path(sys.argv[2]) if len(sys.argv) > 2 else here
base_path = src_dir / 'specctra_two_resistors.kicad_pcb'

print('pcbnew', pcbnew.Version(), '|', pcbnew.FullVersion())
assert pcbnew.Version().startswith('10.0.8'), 'expected KiCad 10.0.8'

MM = pcbnew.FromMM
STROKE = 0.05


def v(x, y):
    return pcbnew.VECTOR2I(MM(x), MM(y))


def shape(parent, kind):
    item = pcbnew.PCB_SHAPE(parent, kind)
    item.SetLayer(pcbnew.Edge_Cuts)
    item.SetWidth(MM(STROKE))
    parent.Add(item)
    return item


def line(parent, start, end):
    """An Edge.Cuts segment between two VECTOR2I points."""
    item = shape(parent, pcbnew.SHAPE_T_SEGMENT)
    item.SetStart(start)
    item.SetEnd(end)
    return item


def arc(parent, start, mid, end):
    item = shape(parent, pcbnew.SHAPE_T_ARC)
    item.SetArcGeometry(start, mid, end)
    return item


def footprint(board, reference):
    fp = pcbnew.FOOTPRINT(board)
    fp.SetReference(reference)
    fp.SetValue(reference)
    fp.SetFPID(pcbnew.LIB_ID('fixture', reference))
    fp.SetLayer(pcbnew.F_Cu)
    board.Add(fp)
    fp.SetPosition(v(0, 0))
    return fp


def pad(fp, number, x, y, width, height, net=None):
    item = pcbnew.PAD(fp)
    item.SetNumber(number)
    item.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECTANGLE)
    item.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    item.SetLayerSet(pcbnew.PAD.SMDMask())
    item.SetSize(pcbnew.F_Cu, v(width, height))
    item.SetPosition(v(x, y))
    if net is not None:
        item.SetNet(net)
    fp.Add(item)
    return item


def load_base():
    """specctra_two_resistors as saved, and its VCC and GND nets."""
    board = pcbnew.LoadBoard(str(base_path))
    title = board.GetTitleBlock()
    title.SetDate('')  # the base's title-block date is left out of the fixtures
    board.SetTitleBlock(title)
    nets = {name: board.FindNet(name) for name in ('VCC', 'GND')}
    assert all(net is not None for net in nets.values()), 'base board lacks VCC or GND'
    return board, nets


def drop_edge_cuts(board):
    removed = 0
    for drawing in list(board.GetDrawings()):
        if drawing.GetLayer() == pcbnew.Edge_Cuts:
            # Delete, not Remove: a removed shape Python frees leaves KiCad 10's
            # bindings returning bare pointers from every later LoadBoard.
            board.Delete(drawing)
            removed += 1
    assert removed == 4, 'expected the base board\'s four Edge.Cuts lines, found %d' % removed


def edge_points(shapes):
    """Each endpoint of the given Edge.Cuts shapes, in nm, with how many meet there.
    The shapes are passed in: KiCad 10's bindings give FOOTPRINT.GraphicalItems()
    as an object Python cannot iterate."""
    counts = {}
    for item in shapes:
        assert item.GetLayer() == pcbnew.Edge_Cuts
        assert item.GetShape() in (pcbnew.SHAPE_T_SEGMENT, pcbnew.SHAPE_T_ARC)
        # The integer getters: GetStart() and GetEnd() come back unwrapped here.
        for key in ((item.GetStartX(), item.GetStartY()), (item.GetEndX(), item.GetEndY())):
            counts[key] = counts.get(key, 0) + 1
    return counts


def board_um(nm):
    """The whole micrometres the Rust reader takes for a board line's coordinate of
    `nm` nanometres: the file holds millimetres, which it multiplies by 1000.0 and
    rounds half away from zero (positive coordinates only here)."""
    millimetres = float('%d.%06d' % divmod(nm, 1000000))
    return int(Decimal(millimetres * 1000.0).quantize(Decimal(1), rounding=ROUND_HALF_UP))


def splits(nm):
    """A coordinate on a half micrometre that rounds up as nanometres divided by
    1000, and down as the millimetres a board line is written in times 1000.0."""
    return nm % 1000 == 500 and board_um(nm) != (nm + 500) // 1000


def save(board, path):
    pcbnew.SaveBoard(str(path), board)
    subprocess.run(['kicad-cli', 'pcb', 'upgrade', '--force', str(path)], check=True)
    assert '(date ' not in path.read_text(), f'{path.name} carries a title-block date'
    for leftover in ('.kicad_pro', '.kicad_prl'):
        extra = path.with_suffix(leftover)
        if extra.exists():
            extra.unlink()


def outline_of(path, infer=False):
    """KiCad's own outline: whether it built, its outline count and holes in each."""
    board = pcbnew.LoadBoard(str(path))
    polys = pcbnew.SHAPE_POLY_SET()
    built = board.GetBoardPolygonOutlines(polys, infer, None, False)
    return built, [polys.HoleCount(i) for i in range(polys.OutlineCount())]


def native_dsn(path, dsn, required=True):
    """KiCad's DSN of the saved board at `dsn`; False, with none written, where KiCad
    refuses (by returning false or raising) and `required` is not set."""
    board = pcbnew.LoadBoard(str(path))
    try:
        exported = pcbnew.ExportSpecctraDSN(board, str(dsn))
    except Exception as error:  # IO_ERROR comes back as a RuntimeError
        if required:
            raise
        print('  ExportSpecctraDSN raised:', str(error).strip().replace('\n', ' '))
        exported = False
    if not exported and not required:
        if dsn.exists():
            dsn.unlink()
        return False
    assert exported, 'ExportSpecctraDSN failed'
    text = dsn.read_text()
    text, n = re.subn(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', text, count=1)
    assert n == 1, 'the DSN root did not read (pcb "path"'
    dsn.write_text(text)
    return True


def tongue(board, nets):
    """TAB1: the board's right-hand edge, drawn by a footprint: a 14 mm line, a
    half-round tongue of 6 mm radius, a 14 mm line, and a pad on each line's side
    of the tongue. Flipped left/right and turned 30 degrees by the caller, KiCad
    saves it as `(at 130 50 30)` with the same local x it was built with and y
    negated, so the board lies toward local -x: the pads at x = -4 are inside it
    and the tongue (x = +6) points out of it."""
    fp = footprint(board, 'TAB1')
    shapes = [
        line(fp, v(0, -20), v(0, -6)),
        arc(fp, v(0, -6), v(6, 0), v(0, 6)),
        line(fp, v(0, 6), v(0, 20)),
    ]
    pad(fp, '1', -4, -12, 2, 1, nets['VCC'])
    pad(fp, '2', -4, 12, 2, 1, nets['GND'])
    return fp, shapes


def resolve(board, shapes):
    """The same shapes in another load of the board, found by their UUIDs."""
    return [board.ResolveItem(pcbnew.KIID(s.m_Uuid.AsString())).Cast() for s in shapes]


out_a = out_dir / 'specctra_footprint_outline.kicad_pcb'
dsn_a = out_dir / 'specctra_footprint_outline.native-kicad-10.dsn'
out_c = out_dir / 'specctra_footprint_outline_half_um.kicad_pcb'
dsn_c = out_dir / 'specctra_footprint_outline_half_um.native-kicad-10.dsn'
out_b = out_dir / 'specctra_footprint_outline_slot.kicad_pcb'
dsn_b = out_dir / 'specctra_footprint_outline_slot.native-kicad-10.dsn'


def tongue_board(path, dy_nm=0):
    """The base board without its four edges, TAB1 placed at (130, 50) mm plus
    `dy_nm` nanometres down, and three board lines from TAB1's two ends round the
    left of the board, so that TAB1's open chain closes the outline. Saved to
    `path`; returns the two free ends of TAB1's chain as built, and as read back
    from the saved file, in nanometres."""
    board, nets = load_base()
    drop_edge_cuts(board)
    fp, shapes = tongue(board, nets)
    fp.SetPosition(pcbnew.VECTOR2I(MM(130), MM(50) + dy_nm))
    fp.Flip(fp.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
    fp.SetOrientationDegrees(30)
    counts = edge_points(shapes)
    built = sorted((p for p, c in counts.items() if c == 1), key=lambda p: p[1])
    assert len(built) == 2 and sorted(counts.values()) == [1, 1, 2, 2], counts
    top, bottom = [pcbnew.VECTOR2I(*p) for p in built]
    line(board, top, v(80, 30))
    line(board, v(80, 30), v(80, 70))
    line(board, v(80, 70), bottom)
    save(board, path)
    saved = pcbnew.LoadBoard(str(path))
    tab = [f for f in saved.GetFootprints() if f.GetReference() == 'TAB1']
    assert len(tab) == 1, 'TAB1 is not in the saved board'
    saved_shapes = resolve(saved, shapes)
    assert all(s.GetParentFootprint().GetReference() == 'TAB1' for s in saved_shapes)
    counts = edge_points(saved_shapes)
    assert sorted(counts.values()) == [1, 1, 2, 2], counts
    read_back = sorted((p for p, c in counts.items() if c == 1), key=lambda p: p[1])
    return built, read_back


def check_and_export(path, dsn):
    built, holes = outline_of(path)
    assert built and holes == [0], ('KiCad did not build one outline without holes', built, holes)
    native_dsn(path, dsn)


# Board A: TAB1 at (130, 50) mm. The ends read back from the file are the ends
# KiCad placed the board lines on.
built, read_back = tongue_board(out_a)
assert built == read_back, (built, read_back)
print('board A: TAB1 ends (nm)', built)
check_and_export(out_a, dsn_a)

# Board C: TAB1 moved down by whole nanometres until one of its ends lies on a
# half micrometre that the board's rounding and the footprint's split, and the
# file reads back to the same end the board line was written at.
for dy in range(1, 2000000):
    if not any(splits(end[1] + dy) for end in built):
        continue
    moved, read_back = tongue_board(out_c, dy)
    if moved == read_back and any(splits(end[1]) for end in moved):
        break
else:
    raise SystemExit('no whole-nanometre move of TAB1 put an end on a splitting half micrometre')
print('board C: TAB1 moved down', dy, 'nm; ends (nm)', moved)
check_and_export(out_c, dsn_c)

# Board B: the base board's own closed rectangle plus SLOT1, a footprint that draws
# a closed 6 x 2 mm rectangle with a pad outside it. KiCad takes that as a hole.
board, nets = load_base()
fp = footprint(board, 'SLOT1')
corners = [(-3, -1), (3, -1), (3, 1), (-3, 1)]
for index, corner in enumerate(corners):
    line(fp, v(*corner), v(*corners[(index + 1) % 4]))
pad(fp, '1', -5, 0, 1, 1)
pad(fp, '2', 5, 0, 1, 1)
fp.SetPosition(v(105, 60))
save(board, out_b)
built, holes = outline_of(out_b)
assert built and holes == [1], ('KiCad did not build one outline with one hole', built, holes)
native_dsn(out_b, dsn_b)
print('board B: one outline, one hole')


# ---------------------------------------------------------------------------
# Boards of every shape kind KiCad chains into an outline, with the holes it cuts.
#
# Each is the base board with its four edges dropped and the shapes below drawn
# in their place. KiCad's own DSN is written beside each board where its exporter writes
# one, whether or not `GetBoardPolygonOutlines` builds an outline from it. What each shape
# kind and each hole case yields is printed, for the README.
# ---------------------------------------------------------------------------


def circle(parent, centre, radius):
    item = shape(parent, pcbnew.SHAPE_T_CIRCLE)
    item.SetStart(v(*centre))
    item.SetEnd(v(centre[0] + radius, centre[1]))
    return item


def rectangle(parent, corner, opposite, radius=0):
    item = shape(parent, pcbnew.SHAPE_T_RECTANGLE)
    item.SetStart(v(*corner))
    item.SetEnd(v(*opposite))
    if radius:
        item.SetCornerRadius(MM(radius))
    return item


def polygon(parent, points):
    item = shape(parent, pcbnew.SHAPE_T_POLY)
    points_set = pcbnew.SHAPE_POLY_SET()
    points_set.NewOutline()
    for x, y in points:
        points_set.Append(MM(x), MM(y))
    item.SetPolyShape(points_set)
    return item


def bezier(parent, start, control1, control2, end):
    item = shape(parent, pcbnew.SHAPE_T_BEZIER)
    item.SetStart(v(*start))
    item.SetBezierC1(v(*control1))
    item.SetBezierC2(v(*control2))
    item.SetEnd(v(*end))
    item.RebuildBezierToSegmentsPointsList(MM(0.005))
    return item


def box_lines(parent, x0, y0, x1, y1):
    corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    for index, corner in enumerate(corners):
        line(parent, v(*corner), v(*corners[(index + 1) % 4]))


def blank_board():
    board, nets = load_base()
    drop_edge_cuts(board)
    return board


def text(parent, label, x, y):
    item = pcbnew.PCB_TEXT(parent)
    item.SetText(label)
    item.SetLayer(pcbnew.Edge_Cuts)
    item.SetPosition(v(x, y))
    parent.Add(item)
    return item


def paste_pad(fp, number, x, y):
    """A pad on F.Paste alone, which the Rust exporter keeps off its routing model."""
    item = pcbnew.PAD(fp)
    item.SetNumber(number)
    item.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECTANGLE)
    item.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    layers = pcbnew.LSET()
    layers.AddLayer(pcbnew.F_Paste)
    item.SetLayerSet(layers)
    item.SetSize(pcbnew.F_Cu, v(1, 1))
    item.SetPosition(v(x, y))
    fp.Add(item)
    return item


def slot_footprint(board, reference, x, y, pad_item=None):
    """A closed 6 x 2 mm rectangle of four lines, and one pad outside it; or, with
    `pad_item`, a copper pad inside it and the pad `pad_item` adds."""
    fp = footprint(board, reference)
    box_lines(fp, -3, -1, 3, 1)
    if pad_item is None:
        pad(fp, '1', 0, 4, 1, 1)
    else:
        pad(fp, '1', -2, 0, 1, 1)
        pad_item(fp)
    fp.SetPosition(v(x, y))
    return fp


shape_boards = {}


def shape_board(name, draw, expect_holes=None):
    """Draws `draw(board)` on a blank board, saves it, and records what KiCad builds.
    With `expect_holes` the outline must build, with those hole counts per outline."""
    path = out_dir / ('specctra_outline_%s.kicad_pcb' % name)
    board = blank_board()
    draw(board)
    save(board, path)
    built, holes = outline_of(path)
    if expect_holes is not None:
        assert built and holes == expect_holes, (name, built, holes)
    dsn = out_dir / ('specctra_outline_%s.native-kicad-10.dsn' % name)
    exported = native_dsn(path, dsn, required=expect_holes is not None)
    shape_boards[name] = (path, dsn if exported else None)
    print('board %s: KiCad builds %s, holes per outline %s, DSN %s'
          % (name, 'an outline' if built else 'none', holes, 'written' if exported else 'not written'))


shape_board('rect', lambda b: rectangle(b, (80, 30), (130, 70)), [0])
shape_board('rounded_rect', lambda b: rectangle(b, (80, 30), (130, 70), 4), [0])
shape_board('circle', lambda b: circle(b, (105, 50), 20), [0])
shape_board('polygon', lambda b: polygon(b, [(80, 30), (130, 30), (130, 70), (105, 60), (80, 70)]), [0])


def curve_board(board):
    line(board, v(80, 30), v(130, 30))
    line(board, v(130, 30), v(130, 70))
    bezier(board, (130, 70), (115, 80), (95, 60), (80, 70))
    line(board, v(80, 70), v(80, 30))


shape_board('curve', curve_board, [0])


def holes_board(board):
    rectangle(board, (80, 30), (130, 70))
    circle(board, (90, 40), 3)
    polygon(board, [(116, 38), (124, 38), (120, 44)])
    box_lines(board, 88, 58, 94, 62)
    rectangle(board, (116, 56), (124, 64))


shape_board('holes', holes_board, [4])


def footprint_holes_board(board):
    """A board of four lines and FPH1, whose four closed loops (a rectangle, a circle,
    a polygon and a line closed by a Bezier curve) are all holes: it draws more than one
    outline. A pad sits outside them."""
    box_lines(board, 80, 30, 130, 70)
    fp = footprint(board, 'FPH1')
    rectangle(fp, (-12, -3), (-6, 3))
    circle(fp, (-2, 0), 2)
    polygon(fp, [(3, -2), (8, -2), (5, 2)])
    line(fp, v(10, -2), v(10, 2))
    bezier(fp, (10, 2), (14, 3), (14, -3), (10, -2))
    pad(fp, '1', 0, 8, 1, 1)
    fp.SetPosition(v(105, 35))


shape_board('footprint_holes', footprint_holes_board, [4])


def crossing_board(board):
    rectangle(board, (80, 30), (110, 70))
    rectangle(board, (100, 35), (130, 75))


shape_board('crossing', crossing_board)


def touching_board(board):
    """A slot whose left edge lies along the board's left edge."""
    box_lines(board, 80, 30, 130, 70)
    slot_footprint(board, 'SLOT2', 83, 60)


shape_board('touching', touching_board)


def trapezoid_board(board):
    box_lines(board, 80, 30, 130, 70)

    def trapezoid(fp):
        item = paste_pad(fp, '2', 0, 0)
        item.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_TRAPEZOID)
        item.SetSize(pcbnew.F_Cu, v(2, 1))
        item.SetDelta(pcbnew.F_Cu, v(0, 0.5))
        return item

    slot_footprint(board, 'SLOT3', 105, 60, trapezoid)


shape_board('trapezoid', trapezoid_board, [1])


def front_inner_back_board(board):
    box_lines(board, 80, 30, 130, 70)

    def per_layer(fp):
        item = paste_pad(fp, '2', 0, 0)
        item.Padstack().SetMode(pcbnew.PADSTACK.MODE_FRONT_INNER_BACK)
        item.SetSize(pcbnew.B_Cu, v(2, 2))
        return item

    slot_footprint(board, 'SLOT4', 105, 60, per_layer)


shape_board('front_inner_back', front_inner_back_board, [1])


def text_board(board):
    """The board's four lines, with text on Edge.Cuts on the board and in a footprint:
    neither is a shape KiCad chains."""
    box_lines(board, 80, 30, 130, 70)
    text(board, 'EDGE', 90, 45)
    fp = footprint(board, 'TXT1')
    text(fp, 'FPEDGE', 0, 0)
    pad(fp, '1', 0, 5, 1, 1)
    fp.SetPosition(v(110, 60))


shape_board('text', text_board, [0])


def turned_footprints_board(board):
    """ROT1, turned 30 degrees, and ROT2, flipped left/right and turned 150 degrees,
    each drawing two closed loops, a rectangle and a rounded rectangle or a circle, with
    a pad outside them: KiCad's holes, whose corners and curves the Rust writer must
    place where KiCad's rotation and flip do (a rectangle turned off a right angle is
    a polygon of KiCad's own making)."""
    box_lines(board, 80, 30, 130, 70)
    first = footprint(board, 'ROT1')
    rectangle(first, (-6, -2), (-1, 2))
    rectangle(first, (1, -2), (6, 2), 1)
    pad(first, '1', 0, 6, 1, 1)
    first.SetPosition(v(90, 52))
    first.SetOrientationDegrees(30)
    second = footprint(board, 'ROT2')
    circle(second, (-3, 0), 2)
    rectangle(second, (2, -2), (6, 2))
    pad(second, '1', 0, 6, 1, 1)
    second.SetPosition(v(120, 52))
    second.Flip(second.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
    second.SetOrientationDegrees(150)


shape_board('turned_footprints', turned_footprints_board, [4])


def back_turned_board(board):
    """BK1, flipped left/right onto B.Cu and turned 37 degrees, drawing a closed line and
    Bezier curve and a rectangle (which KiCad's rotation turns into a polygon), and BK2,
    flipped and turned 90 degrees, drawing a rectangle and a rounded rectangle (which stay
    rectangles at a right angle), each with a pad outside its loops: the footprint-local
    points of a curve and of a rectangle, on the back side at an angle that is not a right
    angle and at one that is, placed where KiCad's rotation and flip put them."""
    box_lines(board, 80, 30, 130, 70)
    first = footprint(board, 'BK1')
    line(first, v(-8, -2), v(-8, 2))
    bezier(first, (-8, 2), (-4, 4), (-4, -4), (-8, -2))
    rectangle(first, (2, -2), (7, 2))
    pad(first, '1', 0, 6, 1, 1)
    first.SetPosition(v(95, 50))
    first.Flip(first.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
    first.SetOrientationDegrees(37)
    second = footprint(board, 'BK2')
    rectangle(second, (-6, -2), (-1, 2))
    rectangle(second, (1, -2), (6, 2), 1)
    pad(second, '1', 0, 6, 1, 1)
    second.SetPosition(v(118, 50))
    second.Flip(second.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
    second.SetOrientationDegrees(90)


shape_board('back_turned', back_turned_board, [4])


def bowtie_board(board):
    line(board, v(80, 30), v(130, 70))
    line(board, v(130, 70), v(130, 30))
    line(board, v(130, 30), v(80, 70))
    line(board, v(80, 70), v(80, 30))


shape_board('bowtie', bowtie_board)


def stray_line_board(board):
    """The four lines of a 50 x 40 mm outline and, inside it, a stray line of 0.004 mm: no
    longer than KiCad's chaining epsilon, so it closes on itself as a loop of two points."""
    box_lines(board, 80, 30, 130, 70)
    line(board, v(100, 50), v(100.004, 50))


shape_board('stray_line', stray_line_board)


def pad_offset_board(board):
    """The board's four lines, and OFF1 clear of them, a closed 6 x 2 mm rectangle with
    one pad at its centre whose shape is offset 8 mm along x, out of the rectangle: KiCad
    takes the loop as a cut-out because that copper is outside it, a cut-out clear of the
    outline, so the boundary is the four lines alone. Were the offset left out the pad would
    lie in the loop, which would be a second outline."""
    box_lines(board, 80, 30, 130, 70)
    fp = footprint(board, 'OFF1')
    box_lines(fp, -3, -1, 3, 1)
    item = pad(fp, '1', 0, 0, 1, 1)
    item.SetOffset(pcbnew.F_Cu, v(8, 0))
    fp.SetPosition(v(150, 60))


shape_board('pad_offset', pad_offset_board, [0])


def gap_board(gap_mm):
    """The four lines of a 50 x 40 mm outline, the top one stopping `gap_mm` short of
    the right one's top end."""
    def draw(board):
        line(board, v(80, 30), v(130 - gap_mm, 30))
        line(board, v(130, 30), v(130, 70))
        line(board, v(130, 70), v(80, 70))
        line(board, v(80, 70), v(80, 30))
    return draw


shape_board('gap_inside', gap_board(0.0099))
shape_board('gap_at_epsilon', gap_board(0.01))


def footprint_bridge_board(board):
    """The four lines with the top one stopping 0.004 mm short of the right one, and BRG1
    drawing a 0.004 mm line across the gap, with a pad inside the outline: alone, the line
    closes on itself within the chaining epsilon, a loop of two points, so KiCad keeps it
    for the board's outline, where it joins the two lines and the corner is a vertex."""
    gap_board(0.004)(board)
    fp = footprint(board, 'BRG1')
    line(fp, v(0, 0), v(0.004, 0))
    pad(fp, '1', -5, 5, 1, 1)
    fp.SetPosition(v(129.996, 30))


shape_board('footprint_bridge', footprint_bridge_board, [0])

for name, (path, dsn) in shape_boards.items():
    assert path.stat().st_size > 0, path
    assert dsn is None or dsn.stat().st_size > 0, dsn


for path in (out_a, dsn_a, out_c, dsn_c, out_b, dsn_b):
    assert path.stat().st_size > 0, path
print('done')
