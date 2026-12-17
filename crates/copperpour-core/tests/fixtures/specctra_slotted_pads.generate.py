"""Generate KiCad-authored boards with slots and offset copper, with KiCad 10's pcbnew API.

Usage: python3 -I specctra_slotted_pads.generate.py [FIXTURES_DIR [OUT_DIR]]

FIXTURES_DIR holds specctra_two_resistors.kicad_pcb (default: this script's directory); the
outputs go to OUT_DIR (default: FIXTURES_DIR). Any unexpected state raises.
"""
from pathlib import Path
import re
import subprocess
import sys
import pcbnew

here = Path(__file__).resolve().parent
fixtures = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else here
out_dir = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else fixtures
out_dir.mkdir(parents=True, exist_ok=True)
base = fixtures / 'specctra_two_resistors.kicad_pcb'
print('KiCad', pcbnew.FullVersion())

MM = 1_000_000  # nanometres per millimetre, KiCad's internal unit


def nm(mm):
    return int(round(mm * MM))


def vec(x_mm, y_mm):
    """A VECTOR2I in whole nanometres; pcbnew.VECTOR2I_MM truncates, 1.4 mm can come out 1 nm short."""
    return pcbnew.VECTOR2I(nm(x_mm), nm(y_mm))


RECT, OVAL = pcbnew.PAD_SHAPE_RECT, pcbnew.PAD_SHAPE_OVAL
CIRCLE, ROUNDRECT = pcbnew.PAD_SHAPE_CIRCLE, pcbnew.PAD_SHAPE_ROUNDRECT
PTH, SMD, NPTH = pcbnew.PAD_ATTRIB_PTH, pcbnew.PAD_ATTRIB_SMD, pcbnew.PAD_ATTRIB_NPTH


def pad_spec(number, shape, size, attribute, drill=None, oval=False, net=None, offset=None,
             turn=0.0, at=None, layers=None, ratio=None, custom=None):
    """One pad, in mm and degrees in the footprint's own frame.

    drill is (x, y) or None for an SMD pad; oval makes it a slot; offset is the copper's (x, y)
    shift from the hole; turn is the pad's own angle; at defaults to 2 mm apart along X; layers
    is 'copperless' for a pad on the mask layers only, else the attribute's default set; custom is
    the outline (x, y) points of a custom-shaped pad's copper, filled, around its circular anchor
    of the given size.
    """
    return dict(number=number, shape=shape, size=size, attribute=attribute, drill=drill, oval=oval,
                net=net, offset=offset, turn=turn, at=at, layers=layers, ratio=ratio,
                custom=custom)


def add_footprint(board, name, reference, x_mm, y_mm, angle_degrees, pads, back=False):
    """Add a footprint built here, with no stock footprint, turned and moved as a whole.

    With back, KiCad's own Flip puts it on the bottom, as the editor does.
    """
    nets = {net: board.FindNet(net) for net in ('VCC', 'GND')}
    assert all(nets.values()), 'the base board lacks VCC or GND'
    footprint = pcbnew.FOOTPRINT(board)
    footprint.SetFPID(pcbnew.LIB_ID('Slots', name))
    footprint.SetReference(reference)
    footprint.SetValue(name)
    footprint.SetAttributes(pcbnew.FP_SMD if all(p['attribute'] == SMD for p in pads)
                            else pcbnew.FP_THROUGH_HOLE)
    # Built at the origin, then turned and moved: both carry the pads along.
    for index, spec in enumerate(pads):
        pad = pcbnew.PAD(footprint)
        pad.SetNumber(spec['number'])
        pad.SetShape(spec['shape'])
        pad.SetSize(vec(*spec['size']))
        pad.SetAttribute(spec['attribute'])
        if spec['layers'] == 'copperless':
            mask_only = pcbnew.LSET()
            mask_only.AddLayer(pcbnew.F_Mask)
            mask_only.AddLayer(pcbnew.B_Mask)
            pad.SetLayerSet(mask_only)
        else:
            pad.SetLayerSet({PTH: pad.PTHMask(), SMD: pad.SMDMask(),
                             NPTH: pad.UnplatedHoleMask()}[spec['attribute']])
        if spec['ratio'] is not None:
            pad.SetRoundRectRadiusRatio(spec['ratio'])
        if spec['custom'] is not None:
            # A pad that is not per-layer keeps its copper under F.Cu.
            pad.SetAnchorPadShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_CIRCLE)
            poly = pcbnew.SHAPE_POLY_SET()
            outline = poly.NewOutline()
            for point_x, point_y in spec['custom']:
                poly.Append(nm(point_x), nm(point_y), outline)
            pad.AddPrimitivePoly(pcbnew.F_Cu, poly, 0, True)
        # The shape first: a round drill takes its y from its x.
        pad.SetDrillShape(
            pcbnew.PAD_DRILL_SHAPE_OBLONG if spec['oval'] else pcbnew.PAD_DRILL_SHAPE_CIRCLE
        )
        # A new pad has a drill; an SMD pad has none.
        pad.SetDrillSize(vec(*(spec['drill'] or (0.0, 0.0))))
        if spec['offset'] is not None:
            pad.SetOffset(vec(*spec['offset']))
        pad.SetOrientationDegrees(spec['turn'])
        pad.SetPosition(vec(*(spec['at'] or (2.0 * index, 0.0))))
        footprint.Add(pad)
    footprint.SetOrientationDegrees(angle_degrees)
    footprint.SetPosition(vec(x_mm, y_mm))
    board.Add(footprint)
    if back:
        footprint.Flip(footprint.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
        assert footprint.GetLayer() == pcbnew.B_Cu, 'the footprint is not on the bottom'
    # The nets belong to the board, so they are set once the footprint is on it.
    wanted = {spec['number']: spec['net'] for spec in pads if spec['attribute'] != NPTH}
    for pad in footprint.Pads():
        if wanted.get(pad.GetNumber()) is not None:
            pad.SetNet(nets[wanted[pad.GetNumber()]])
    return footprint


def save(board, name):
    """Save, let KiCad upgrade the file, and reload it as KiCad reads it back."""
    path = out_dir / f'{name}.kicad_pcb'
    assert pcbnew.SaveBoard(str(path), board, True), f'SaveBoard failed for {path}'  # True: no project file
    subprocess.run(['kicad-cli', 'pcb', 'upgrade', '--force', str(path)], check=True)
    assert '(date ' not in path.read_text(), f'{path.name} carries a title-block date'
    return path, pcbnew.LoadBoard(str(path))


def check_pads(board, expected):
    """expected: {(reference, number): expect(...)} as KiCad reloaded the pads.

    KiCad gives a non-plated pad no number, so there the key's second item is hole_id().
    """
    seen = {}
    for footprint in board.GetFootprints():
        for pad in footprint.Pads():
            number = pad.GetNumber() or hole_id(pad.GetSize().x, pad.GetSize().y)
            key = (footprint.GetReference(), number)
            drill = pad.GetDrillSize()
            seen[key] = (
                pad.GetAttribute(),
                pad.GetShape(),
                (pad.GetSize().x, pad.GetSize().y),
                pad.GetDrillShape() == pcbnew.PAD_DRILL_SHAPE_OBLONG,
                (drill.x, drill.y),
                (pad.GetOffset().x, pad.GetOffset().y),
                (pad.IsOnLayer(pcbnew.F_Cu), pad.IsOnLayer(pcbnew.B_Cu)),
            )
    for key, want in expected.items():
        assert seen.get(key) == want, f'{key}: KiCad holds {seen.get(key)}, wanted {want}'


def hole_id(size_x_nm, size_y_nm):
    """A non-plated pad's key: its size in nm, the one thing that tells these apart."""
    return f'hole {size_x_nm}x{size_y_nm}'


def check_nets(board, expected):
    """expected: {(reference, number): net name}, as KiCad reloaded the pads."""
    seen = {
        (footprint.GetReference(), pad.GetNumber()): pad.GetNetname()
        for footprint in board.GetFootprints()
        for pad in footprint.Pads()
        if footprint.GetReference().startswith(('J', 'H'))
    }
    assert seen == expected, f'KiCad holds nets {seen}, wanted {expected}'


def expect(attribute, shape, size, oval, drill, offset=(0.0, 0.0), copper=(True, True)):
    """What a reloaded pad holds; copper is whether it is on F.Cu and on B.Cu."""
    return (
        attribute,
        shape,
        (nm(size[0]), nm(size[1])),
        oval,
        (nm(drill[0]), nm(drill[1])),
        (nm(offset[0]), nm(offset[1])),
        copper,
    )


def squeeze(text):
    """Whitespace and the line breaks KiCad's writer puts between lists, taken out."""
    return re.sub(r' ?([()]) ?', r'\1', re.sub(r'\s+', ' ', text))


def require_text(path, *fragments):
    """KiCad's own serialisation must hold each fragment."""
    text = squeeze(path.read_text())
    for fragment in fragments:
        assert squeeze(fragment) in text, f'{path.name} lacks {fragment}'


def fresh():
    board = pcbnew.LoadBoard(str(base))
    assert sorted(f.GetReference() for f in board.GetFootprints()) == ['R1', 'R2'], 'unexpected base'
    title = board.GetTitleBlock()
    title.SetDate('')  # the base's title-block date is left out of the fixtures
    board.SetTitleBlock(title)
    return board


def export_dsn(board, name):
    """KiCad's own export of the saved board; only the root path atom is normalized."""
    dsn = out_dir / f'{name}.native-kicad-10.dsn'
    assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
    text, count = re.subn(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', dsn.read_text(), count=1)
    assert count == 1, 'the root (pcb ...) atom was not as expected'
    dsn.write_text(text)
    return text


# 1. The board the slot tests export. J1 is turned 90 degrees; its pads are 1.2 x 1.75 mm.
#    Pad 1 is a rectangle with a slot 1 x 0.6 mm (x longer than y), pad 2 an oval with a slot
#    0.75 x 1.2 mm (y longer than x): the shorter side differs from x on one and from y on the
#    other. J2's pad 1 has an oval drill of equal sides, which KiCad writes as one number, on
#    copper of its own; its pad 2 has a round drill on the oval copper of J1's pad 2. J3 has the
#    copper of J1's two pads with narrower drills (a 1 x 0.5 mm slot, a round 0.5 mm), which
#    KiCad's DSN gives the padstacks of J1's pads.
board = fresh()
add_footprint(board, 'SLOTS_A', 'J1', 92, 60, 90, [
    pad_spec('1', RECT, (1.2, 1.75), PTH, (1.0, 0.6), True, 'VCC'),
    pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.75, 1.2), True, 'GND'),
])
add_footprint(board, 'SLOTS_B', 'J2', 120, 60, 0, [
    pad_spec('1', RECT, (1.4, 1.4), PTH, (0.8, 0.8), True, 'VCC'),
    pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.75, 0.75), False, 'GND'),
])
add_footprint(board, 'SLOTS_C', 'J3', 105, 40, 0, [
    pad_spec('1', RECT, (1.2, 1.75), PTH, (1.0, 0.5), True, 'VCC'),
    pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.5, 0.5), False, 'GND'),
])
name = 'specctra_slotted_pads'
path, board = save(board, name)
check_pads(board, {
    ('J1', '1'): expect(PTH, RECT, (1.2, 1.75), True, (1.0, 0.6)),
    ('J1', '2'): expect(PTH, OVAL, (1.2, 1.75), True, (0.75, 1.2)),
    ('J2', '1'): expect(PTH, RECT, (1.4, 1.4), True, (0.8, 0.8)),
    ('J2', '2'): expect(PTH, OVAL, (1.2, 1.75), False, (0.75, 0.75)),
    ('J3', '1'): expect(PTH, RECT, (1.2, 1.75), True, (1.0, 0.5)),
    ('J3', '2'): expect(PTH, OVAL, (1.2, 1.75), False, (0.5, 0.5)),
})
check_nets(board, {('J1', '1'): 'VCC', ('J1', '2'): 'GND', ('J2', '1'): 'VCC', ('J2', '2'): 'GND',
                   ('J3', '1'): 'VCC', ('J3', '2'): 'GND'})
# KiCad writes the equal-sided oval drill as one number.
require_text(path, '(drill oval 1 0.6)', '(drill oval 0.75 1.2)', '(drill oval 0.8)', '(drill 0.75)',
             '(drill oval 1 0.5)', '(drill 0.5)')
text = export_dsn(board, name)
for padstack in (
    'Rect[A]Pad_1200.000000x1750.000000_um',
    'Oval[A]Pad_1200.000000x1750.000000_um',
    'Rect[A]Pad_1400.000000x1400.000000_um',
):
    assert f'(padstack {padstack}' in text, f'the DSN lacks padstack {padstack}'
    assert text.count(f'(padstack {padstack}') == 1, f'the DSN repeats padstack {padstack}'

# 2. Copper offset from the hole (KiCad files it inside the drill). J1 is turned 90 degrees, J2
#    30, with a pad of its own turned 20: round and slotted holes under a rectangle, an oval, a
#    circle and a rounded rectangle. J3 is SMD pads, one of each shape, one turned 45 degrees,
#    with the offset KiCad files as `(drill (offset x y))`. J4 is on the bottom, turned -30
#    degrees before KiCad flips it, a through-hole rectangle turned 25 and an SMD oval 3 mm away.
board = fresh()
add_footprint(board, 'OFFSET_A', 'J1', 92, 60, 90, [
    pad_spec('1', RECT, (1.2, 1.75), PTH, (0.5, 0.5), False, 'VCC', offset=(0.2, -0.15)),
    pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.6, 1.0), True, 'GND', offset=(-0.15, 0.2)),
])
add_footprint(board, 'OFFSET_B', 'J2', 118, 60, 30, [
    pad_spec('1', CIRCLE, (1.6, 1.6), PTH, (0.6, 0.6), False, 'VCC', offset=(0.3, 0.1)),
    pad_spec('2', ROUNDRECT, (1.4, 1.4), PTH, (0.5, 0.8), True, 'GND', offset=(0.1, -0.2),
             turn=20.0, ratio=0.25),
])
add_footprint(board, 'OFFSET_C', 'J3', 100, 40, 0, [
    pad_spec('1', CIRCLE, (1.0, 1.0), SMD, net='VCC', offset=(0.1, -0.2)),
    pad_spec('2', RECT, (1.2, 0.8), SMD, net='GND', offset=(0.25, 0.15)),
    pad_spec('3', OVAL, (1.6, 0.8), SMD, net='VCC', offset=(-0.3, 0.1), turn=45.0),
    pad_spec('4', ROUNDRECT, (1.0, 1.2), SMD, net='GND', offset=(0.2, 0.2), ratio=0.25),
])
add_footprint(board, 'OFFSET_D', 'J4', 118, 40, -30, [
    pad_spec('1', RECT, (1.2, 1.75), PTH, (0.5, 0.5), False, 'VCC', offset=(0.15, 0.2), turn=25.0),
    pad_spec('2', OVAL, (1.6, 0.8), SMD, net='GND', offset=(-0.2, 0.15), at=(3.0, 0.0)),
], back=True)
name = 'specctra_pad_offsets'
path, board = save(board, name)
check_pads(board, {
    ('J1', '1'): expect(PTH, RECT, (1.2, 1.75), False, (0.5, 0.5), (0.2, -0.15)),
    ('J1', '2'): expect(PTH, OVAL, (1.2, 1.75), True, (0.6, 1.0), (-0.15, 0.2)),
    ('J2', '1'): expect(PTH, CIRCLE, (1.6, 1.6), False, (0.6, 0.6), (0.3, 0.1)),
    ('J2', '2'): expect(PTH, ROUNDRECT, (1.4, 1.4), True, (0.5, 0.8), (0.1, -0.2)),
    ('J3', '1'): expect(SMD, CIRCLE, (1.0, 1.0), False, (0.0, 0.0), (0.1, -0.2), (True, False)),
    ('J3', '2'): expect(SMD, RECT, (1.2, 0.8), False, (0.0, 0.0), (0.25, 0.15), (True, False)),
    ('J3', '3'): expect(SMD, OVAL, (1.6, 0.8), False, (0.0, 0.0), (-0.3, 0.1), (True, False)),
    ('J3', '4'): expect(SMD, ROUNDRECT, (1.0, 1.2), False, (0.0, 0.0), (0.2, 0.2), (True, False)),
    # Flipped to the bottom, a pad's offset is mirrored top to bottom.
    ('J4', '1'): expect(PTH, RECT, (1.2, 1.75), False, (0.5, 0.5), (0.15, -0.2)),
    ('J4', '2'): expect(SMD, OVAL, (1.6, 0.8), False, (0.0, 0.0), (-0.2, -0.15), (False, True)),
})
check_nets(board, {('J1', '1'): 'VCC', ('J1', '2'): 'GND', ('J2', '1'): 'VCC', ('J2', '2'): 'GND',
                   ('J3', '1'): 'VCC', ('J3', '2'): 'GND', ('J3', '3'): 'VCC', ('J3', '4'): 'GND',
                   ('J4', '1'): 'VCC', ('J4', '2'): 'GND'})
require_text(path, '(drill 0.5 (offset 0.2 -0.15))', '(drill oval 0.6 1 (offset -0.15 0.2))',
             '(drill 0.6 (offset 0.3 0.1))', '(drill oval 0.5 0.8 (offset 0.1 -0.2))',
             '(drill (offset 0.1 -0.2))', '(drill (offset 0.25 0.15))', '(drill (offset -0.3 0.1))',
             '(drill (offset 0.2 0.2))', '(drill 0.5 (offset 0.15 -0.2))', '(drill (offset -0.2 -0.15))')
text = export_dsn(board, name)
# KiCad names a padstack by its offset, so each of these copper shapes has one: five through-hole
# ones, and five top ones, as it writes J4 flipped to the top.
assert len(re.findall(r'\(padstack "?\w+\[A\]\[', text)) == 5, 'the DSN lacks the offset through-hole padstacks'
assert len(re.findall(r'\(padstack "?\w+\[T\]\[', text)) == 5, 'the DSN lacks the offset top padstacks'
assert '[B][' not in text, 'the DSN holds a bottom padstack'

# 3. Non-plated slots. KiCad gives a non-plated pad no number, so the pads below are told apart by
#    their sizes. H1 is turned 90 degrees: a round hole (pad 1), a slot 2 x 1 mm with no
#    copper layer (pad 2) and a slot 1 x 2 mm with copper layers (pad 3), whose own turn is 20.
#    H2 is on the bottom, turned 20 degrees before KiCad flips it: a slot 0.8 x 1.6 mm with no
#    copper layer (pad 1) and a slot 1.6 x 0.8 mm with copper layers (pad 2), turned 15.
#    H3 is a round hole whose drill is oval with equal sides, which KiCad writes as one number.
#    H1 is turned 90 degrees and placed so that its copperless slot (pad 2) is centred on the line
#    between R1 and R2, at y = 50 mm, which a router has to go round.
board = fresh()
add_footprint(board, 'HOLES_A', 'H1', 105, 54, 90, [
    pad_spec('1', CIRCLE, (1.0, 1.0), NPTH, (1.0, 1.0), False, at=(0.0, 0.0)),
    pad_spec('2', OVAL, (2.0, 1.0), NPTH, (2.0, 1.0), True, at=(4.0, 0.0), layers='copperless'),
    pad_spec('3', OVAL, (1.0, 2.0), NPTH, (1.0, 2.0), True, at=(8.0, 0.0), turn=20.0),
])
add_footprint(board, 'HOLES_B', 'H2', 120, 45, 20, [
    pad_spec('1', OVAL, (0.8, 1.6), NPTH, (0.8, 1.6), True, at=(0.0, 0.0), layers='copperless'),
    pad_spec('2', OVAL, (1.6, 0.8), NPTH, (1.6, 0.8), True, at=(4.0, 0.0), turn=15.0),
], back=True)
add_footprint(board, 'HOLES_C', 'H3', 95, 40, 0, [
    pad_spec('1', CIRCLE, (1.2, 1.2), NPTH, (1.2, 1.2), True, at=(0.0, 0.0)),
])
name = 'specctra_slotted_holes'
path, board = save(board, name)
check_pads(board, {
    ('H1', hole_id(nm(1.0), nm(1.0))): expect(NPTH, CIRCLE, (1.0, 1.0), False, (1.0, 1.0)),
    ('H1', hole_id(nm(2.0), nm(1.0))): expect(NPTH, OVAL, (2.0, 1.0), True, (2.0, 1.0),
                                              copper=(False, False)),
    ('H1', hole_id(nm(1.0), nm(2.0))): expect(NPTH, OVAL, (1.0, 2.0), True, (1.0, 2.0)),
    ('H2', hole_id(nm(0.8), nm(1.6))): expect(NPTH, OVAL, (0.8, 1.6), True, (0.8, 1.6),
                                              copper=(False, False)),
    ('H2', hole_id(nm(1.6), nm(0.8))): expect(NPTH, OVAL, (1.6, 0.8), True, (1.6, 0.8)),
    ('H3', hole_id(nm(1.2), nm(1.2))): expect(NPTH, CIRCLE, (1.2, 1.2), True, (1.2, 1.2)),
})
# Every one of these pads is unnumbered and on no net.
check_nets(board, {('H1', ''): '', ('H2', ''): '', ('H3', ''): ''})
# The copperless slot is on the line between the resistors, whose pads are at y = 50 mm.
slot = [pad for pad in board.FindFootprintByReference('H1').Pads()
        if (pad.GetSize().x, pad.GetSize().y) == (nm(2.0), nm(1.0))]
assert len(slot) == 1, 'H1 lacks its copperless slot'
slot_x, slot_y = slot[0].GetPosition().x / MM, slot[0].GetPosition().y / MM
assert abs(slot_y - 50.0) < 0.1 and 100.0 < slot_x < 110.0, f'the slot is at {slot_x}, {slot_y} mm'
require_text(path, '(drill oval 2 1)', '(drill oval 1 2)', '(drill oval 0.8 1.6)', '(drill oval 1.6 0.8)',
             '(drill oval 1.2)')
text = export_dsn(board, name)
# KiCad writes each round hole (H1's pad 1 and H3) as a keep-out on each copper layer, the copper
# slots as pads, and nothing for the slot with no copper layer.
flat = ' '.join(text.split())
assert flat.count('(keepout "" (circle') == 4, 'the DSN lacks the round hole keep-outs on each layer'
assert '(padstack Oval[A]Pad_1000.000000x2000.000000_um' in text, 'the DSN lacks the 1 x 2 mm slot pad'
assert '(padstack Oval[A]Pad_1600.000000x800.000000_um' in text, 'the DSN lacks the 1.6 x 0.8 mm slot pad'
assert 'Pad_2000.000000x1000.000000_um' not in text, 'the DSN holds the copperless 2 x 1 mm slot'
assert 'Pad_800.000000x1600.000000_um' not in text, 'the DSN holds the copperless 0.8 x 1.6 mm slot'

# 4 to 10. Boards that are refused, each with one cause on pad 1: a 1.2 x 1.75 mm rectangle with
#    a slot as wide as the copper (1.2 x 0.6 mm) or as long as it (0.75 x 1.75 mm), a round
#    drill as wide as the copper (1.2 mm), a hole whose offset copper no longer covers it: a round
#    0.75 mm drill with the copper shifted 0.3 mm along x, and a slot 0.6 x 1 mm shifted 0.4 mm
#    along y; or a 1.6 mm circle whose copper is shifted along both axes, which a box test passes:
#    a round 0.6 mm drill with the copper shifted 0.45 mm on each, and a slot 0.4 x 1.2 mm with
#    the copper shifted 0.5 mm across its length, whose end then leaves the circle.
REFUSED = (
    ('specctra_slot_equals_copper_x', RECT, (1.2, 1.75), True, (1.2, 0.6), None,
     '(drill oval 1.2 0.6)'),
    ('specctra_slot_equals_copper_y', RECT, (1.2, 1.75), True, (0.75, 1.75), None,
     '(drill oval 0.75 1.75)'),
    ('specctra_round_drill_equals_copper', RECT, (1.2, 1.75), False, (1.2, 1.2), None,
     '(drill 1.2)'),
    ('specctra_offset_leaves_hole_x', RECT, (1.2, 1.75), False, (0.75, 0.75), (0.3, 0.0),
     '(drill 0.75 (offset 0.3 0))'),
    ('specctra_offset_leaves_hole_y', RECT, (1.2, 1.75), True, (0.6, 1.0), (0.0, 0.4),
     '(drill oval 0.6 1 (offset 0 0.4))'),
    ('specctra_offset_leaves_hole_circle', CIRCLE, (1.6, 1.6), False, (0.6, 0.6), (0.45, 0.45),
     '(drill 0.6 (offset 0.45 0.45))'),
    ('specctra_offset_leaves_slot_circle', CIRCLE, (1.6, 1.6), True, (0.4, 1.2), (0.5, 0.0),
     '(drill oval 0.4 1.2 (offset 0.5 0))'),
)
for name, shape, size, oval, drill, offset, written in REFUSED:
    board = fresh()
    add_footprint(board, 'SLOTS_BAD', 'J1', 92, 60, 90, [
        pad_spec('1', shape, size, PTH, drill, oval, 'VCC', offset=offset),
        pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.75, 0.75), False, 'GND'),
    ])
    path, board = save(board, name)
    check_pads(board, {
        ('J1', '1'): expect(PTH, shape, size, oval, drill, offset or (0.0, 0.0)),
        ('J1', '2'): expect(PTH, OVAL, (1.2, 1.75), False, (0.75, 0.75)),
    })
    check_nets(board, {('J1', '1'): 'VCC', ('J1', '2'): 'GND'})
    require_text(path, written)

# 11. A non-plated slot with copper around it: an oval hole 1 x 2 mm under a 1.4 x 2.4 mm pad
#     on the copper layers, which a DSN cannot carry. It is refused.
name = 'specctra_slot_copper_around'
board = fresh()
add_footprint(board, 'HOLES_BAD', 'H1', 90, 45, 0, [
    pad_spec('1', OVAL, (1.4, 2.4), NPTH, (1.0, 2.0), True, at=(0.0, 0.0)),
])
path, board = save(board, name)
check_pads(board, {
    ('H1', hole_id(nm(1.4), nm(2.4))): expect(NPTH, OVAL, (1.4, 2.4), True, (1.0, 2.0)),
})
check_nets(board, {('H1', ''): ''})
require_text(path, '(drill oval 1 2)')

# 12. Offsets that adoption must read exactly as KiCad prints them. J1 is a 1.6 mm circle with a
#     round 0.6 mm drill whose copper is shifted 0.34 mm on each axis, just inside (the hole
#     reaches 0.019 mm from its edge); a 1.2 x 1.75 mm oval, whose drill 0.5 mm is round, shifted
#     0.1472 x -0.047218 mm, so that the spine's end -275 + 47.218 um is not the double nearest
#     -227.782 (in floating point it is -227.78199999999998) and KiCad prints it with six
#     significant figures; and a 1.4 mm square with an equal-sided oval drill (written as one
#     number) shifted 0.2 x 0.1 mm.
name = 'specctra_offset_cases'
board = fresh()
add_footprint(board, 'OFFSET_E', 'J1', 92, 60, 0, [
    pad_spec('1', CIRCLE, (1.6, 1.6), PTH, (0.6, 0.6), False, 'VCC', offset=(0.34, 0.34),
             at=(0.0, 0.0)),
    pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.5, 0.5), False, 'GND', offset=(0.1472, -0.047218),
             at=(3.0, 0.0)),
    pad_spec('3', RECT, (1.4, 1.4), PTH, (0.8, 0.8), True, 'VCC', offset=(0.2, 0.1),
             at=(6.0, 0.0)),
])
path, board = save(board, name)
check_pads(board, {
    ('J1', '1'): expect(PTH, CIRCLE, (1.6, 1.6), False, (0.6, 0.6), (0.34, 0.34)),
    ('J1', '2'): expect(PTH, OVAL, (1.2, 1.75), False, (0.5, 0.5), (0.1472, -0.047218)),
    ('J1', '3'): expect(PTH, RECT, (1.4, 1.4), True, (0.8, 0.8), (0.2, 0.1)),
})
check_nets(board, {('J1', '1'): 'VCC', ('J1', '2'): 'GND', ('J1', '3'): 'VCC'})
require_text(path, '(drill 0.6 (offset 0.34 0.34))', '(drill 0.5 (offset 0.1472 -0.047218))',
             '(drill oval 0.8 (offset 0.2 0.1))')
text = export_dsn(board, name)
# The spine's two ends, as KiCad prints them to six figures.
assert '147.2 -227.782 147.2 322.218' in ' '.join(text.split()), 'the DSN lacks the offset oval spine'
assert -275.0 + 47.218 != -227.782, 'the sum is the nearest double, so it does not need the snapping'

# 13. A rectangle whose offset is not a whole number of micrometres: its copper corners are
#     then on half micrometres, which native adoption compares as KiCad prints them. Pad 1
#     is a 1.2 x 1.75 mm rectangle with a round 0.5 mm drill, shifted 0.2005 x -0.15 mm.
name = 'specctra_offset_rect_fraction'
board = fresh()
add_footprint(board, 'OFFSET_F', 'J1', 92, 60, 0, [
    pad_spec('1', RECT, (1.2, 1.75), PTH, (0.5, 0.5), False, 'VCC', offset=(0.2005, -0.15)),
    pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.75, 0.75), False, 'GND'),
])
path, board = save(board, name)
check_pads(board, {
    ('J1', '1'): expect(PTH, RECT, (1.2, 1.75), False, (0.5, 0.5), (0.2005, -0.15)),
    ('J1', '2'): expect(PTH, OVAL, (1.2, 1.75), False, (0.75, 0.75)),
})
check_nets(board, {('J1', '1'): 'VCC', ('J1', '2'): 'GND'})
require_text(path, '(drill 0.5 (offset 0.2005 -0.15))')
export_dsn(board, name)

# 14. Through-hole pads of custom shape whose copper is one polygon and whose drills differ: 0.5 mm
#     and 0.7 mm round, under a 1 mm circular anchor with a 3 x 1 mm rectangle of copper. KiCad's
#     DSN gives them one padstack.
name = 'specctra_custom_drills'
board = fresh()
OUTLINE = ((-0.5, -0.5), (2.5, -0.5), (2.5, 0.5), (-0.5, 0.5))
add_footprint(board, 'CUSTOM_A', 'J1', 92, 60, 0, [
    pad_spec('1', pcbnew.PAD_SHAPE_CUSTOM, (1.0, 1.0), PTH, (0.5, 0.5), False, 'VCC',
             at=(0.0, 0.0), custom=OUTLINE),
    pad_spec('2', pcbnew.PAD_SHAPE_CUSTOM, (1.0, 1.0), PTH, (0.7, 0.7), False, 'GND',
             at=(0.0, 3.0), custom=OUTLINE),
])
path, board = save(board, name)
check_pads(board, {
    ('J1', '1'): expect(PTH, pcbnew.PAD_SHAPE_CUSTOM, (1.0, 1.0), False, (0.5, 0.5)),
    ('J1', '2'): expect(PTH, pcbnew.PAD_SHAPE_CUSTOM, (1.0, 1.0), False, (0.7, 0.7)),
})
check_nets(board, {('J1', '1'): 'VCC', ('J1', '2'): 'GND'})
require_text(path, '(drill 0.5)', '(drill 0.7)', '(options', '(primitives')
text = export_dsn(board, name)
assert len(re.findall(r'\(padstack "?Cust\[', text)) == 1, 'the DSN has not one custom padstack'

# 15. A custom pad whose circular anchor is 1.6 mm, with a round 0.6 mm drill and the copper
#     shifted 0.45 mm on each axis: the hole leaves the anchor circle (by 136 um, as in
#     specctra_offset_leaves_hole_circle) though it is inside the anchor's bounding box. It is
#     refused.
name = 'specctra_custom_offset_leaves_hole'
board = fresh()
add_footprint(board, 'CUSTOM_BAD', 'J1', 92, 60, 0, [
    pad_spec('1', pcbnew.PAD_SHAPE_CUSTOM, (1.6, 1.6), PTH, (0.6, 0.6), False, 'VCC',
             offset=(0.45, 0.45), at=(0.0, 0.0), custom=OUTLINE),
    pad_spec('2', OVAL, (1.2, 1.75), PTH, (0.75, 0.75), False, 'GND', at=(5.0, 0.0)),
])
path, board = save(board, name)
check_pads(board, {
    ('J1', '1'): expect(PTH, pcbnew.PAD_SHAPE_CUSTOM, (1.6, 1.6), False, (0.6, 0.6), (0.45, 0.45)),
    ('J1', '2'): expect(PTH, OVAL, (1.2, 1.75), False, (0.75, 0.75)),
})
check_nets(board, {('J1', '1'): 'VCC', ('J1', '2'): 'GND'})
require_text(path, '(drill 0.6 (offset 0.45 0.45))', '(anchor circle)')

# 16. A non-plated round hole whose copper is beyond it along y only: a 1.7 mm hole under a
#     1.7 x 2.2 mm oval pad on the copper layers, which a DSN cannot carry. It is refused.
name = 'specctra_hole_copper_one_axis'
board = fresh()
add_footprint(board, 'HOLES_BAD', 'H1', 90, 45, 0, [
    pad_spec('1', OVAL, (1.7, 2.2), NPTH, (1.7, 1.7), False, at=(0.0, 0.0)),
])
path, board = save(board, name)
check_pads(board, {
    ('H1', hole_id(nm(1.7), nm(2.2))): expect(NPTH, OVAL, (1.7, 2.2), False, (1.7, 1.7)),
})
check_nets(board, {('H1', ''): ''})
require_text(path, '(drill 1.7)')

# 17. Non-plated slots turned past a half turn, whose direction the manifest records from 0 up to
#     180 degrees. H1 is on the top: a slot 1.4 x 0.7 mm with no copper layer, its pad turned 200
#     degrees. H2 is on the bottom, turned 30 degrees before KiCad flips it: a slot 0.7 x 1.4 mm
#     with no copper layer, its pad turned 200 degrees.
name = 'specctra_slot_turns'
board = fresh()
add_footprint(board, 'TURNS_A', 'H1', 95, 40, 0, [
    pad_spec('1', OVAL, (1.4, 0.7), NPTH, (1.4, 0.7), True, at=(0.0, 0.0), turn=200.0,
             layers='copperless'),
])
add_footprint(board, 'TURNS_B', 'H2', 120, 45, 30, [
    pad_spec('1', OVAL, (0.7, 1.4), NPTH, (0.7, 1.4), True, at=(0.0, 0.0), turn=200.0,
             layers='copperless'),
], back=True)
path, board = save(board, name)
check_pads(board, {
    ('H1', hole_id(nm(1.4), nm(0.7))): expect(NPTH, OVAL, (1.4, 0.7), True, (1.4, 0.7),
                                              copper=(False, False)),
    ('H2', hole_id(nm(0.7), nm(1.4))): expect(NPTH, OVAL, (0.7, 1.4), True, (0.7, 1.4),
                                              copper=(False, False)),
})
check_nets(board, {('H1', ''): '', ('H2', ''): ''})
require_text(path, '(drill oval 1.4 0.7)', '(drill oval 0.7 1.4)')
top_pad = next(iter(board.FindFootprintByReference('H1').Pads()))
assert abs((top_pad.GetOrientationDegrees() - 20.0) % 180.0) < 1e-6 or \
    abs((top_pad.GetOrientationDegrees() - 20.0) % 180.0 - 180.0) < 1e-6, 'H1 pad is not at 200 degrees'
