"""Generate a KiCad-authored four-layer board with a stock BGA, and KiCad's own Specctra DSN of it, with KiCad 10's pcbnew API.

Usage: python3 -I specctra_protected_wiring.generate.py [FIXTURES_DIR [OUT_DIR]]

FIXTURES_DIR holds specctra_two_resistors.kicad_pcb (default: this script's directory); the
outputs go to OUT_DIR (default: FIXTURES_DIR). Any unexpected state raises.

KICAD_FOOTPRINT_DIR and KICAD_CLI override the Linux defaults below (on macOS:
/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints and
/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli).
"""
from pathlib import Path
import os
import re
import subprocess
import sys
import pcbnew

here = Path(__file__).resolve().parent
fixtures = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else here
out_dir = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else fixtures
out_dir.mkdir(parents=True, exist_ok=True)
footprints = os.environ.get('KICAD_FOOTPRINT_DIR', '/usr/share/kicad/footprints')
kicad_cli = os.environ.get('KICAD_CLI', 'kicad-cli')
name = 'specctra_protected_wiring'
out = out_dir / f'{name}.kicad_pcb'
dsn = out_dir / f'{name}.native-kicad-10.dsn'
print('KiCad', pcbnew.FullVersion())

MM = 1_000_000  # nanometres per millimetre, KiCad's internal unit
BGA_LIBRARY, BGA = 'Package_BGA', 'BGA-24_8x8mm_Layout5x5_P1.0mm'
BGA_AT = (95, 40)  # mm
# The balls that carry a net, all on the outer ring of the 5 x 5 grid and none at a corner: two
# on the east side (B5, D5) and two on the south side (E2, E4). The other 20 balls have no net.
BALL_NETS = {'B5': 'VCC', 'D5': 'GND', 'E4': 'VCC', 'E2': 'GND'}
# KiCad's y axis points down: ball B5 is 2 mm east and 1 mm north of the part's origin.
BALL_AT = {'B5': (2, -1), 'D5': (2, 1), 'E4': (1, 2), 'E2': (-1, 2)}


def nm(mm):
    return int(round(mm * MM))


def vec(x_mm, y_mm):
    """A VECTOR2I in whole nanometres; pcbnew.VECTOR2I_MM truncates, 1.4 mm can come out 1 nm short."""
    return pcbnew.VECTOR2I(nm(x_mm), nm(y_mm))


board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))
assert sorted(f.GetReference() for f in board.GetFootprints()) == ['R1', 'R2'], 'unexpected base'
title = board.GetTitleBlock()
title.SetDate('')  # the base's title-block date is left out of the fixture
board.SetTitleBlock(title)

# Four copper layers: on two signal layers Freerouting 2.6.0 turns the fanout, which holds
# the BGA escape, off for a part of 16 or more round balls (router.fanout.two_layer_bga).
board.SetCopperLayerCount(4)
assert board.GetCopperLayerCount() == 4, 'the board is not four-layer'

ball_part = pcbnew.FootprintLoad(f'{footprints}/{BGA_LIBRARY}.pretty', BGA)
assert ball_part is not None, f'{BGA_LIBRARY}:{BGA} is not in {footprints}'
ball_part.SetReference('U1')
ball_part.SetPosition(vec(*BGA_AT))
board.Add(ball_part)
for pad in ball_part.Pads():
    if pad.GetNumber() in BALL_NETS:
        net = board.FindNet(BALL_NETS[pad.GetNumber()])
        assert net is not None, f'the base board lacks net {BALL_NETS[pad.GetNumber()]}'
        pad.SetNet(net)

assert pcbnew.SaveBoard(str(out), board, True), f'SaveBoard failed for {out}'  # True: no project file
subprocess.run([kicad_cli, 'pcb', 'upgrade', '--force', str(out)], check=True)
assert '(date ' not in out.read_text(), f'{out.name} carries a title-block date'

# What KiCad reads back from the saved file.
board = pcbnew.LoadBoard(str(out))
assert board.GetCopperLayerCount() == 4, 'the saved board is not four-layer'
parts = {f.GetReference(): f for f in board.GetFootprints()}
assert sorted(parts) == ['R1', 'R2', 'U1'], f'unexpected footprints {sorted(parts)}'
u1 = parts['U1']
assert str(u1.GetFPID().GetLibItemName()) == BGA, f'U1 is {u1.GetFPID().GetLibItemName()}'
assert (u1.GetPosition().x, u1.GetPosition().y) == (nm(BGA_AT[0]), nm(BGA_AT[1])), 'U1 is misplaced'
assert u1.GetOrientationDegrees() == 0, 'U1 is turned'
assert u1.GetLayer() == pcbnew.F_Cu, 'U1 is not on the top'
pads = list(u1.Pads())
assert len(pads) == 24, f'U1 has {len(pads)} pads, wanted 24'
assert all(p.GetAttribute() == pcbnew.PAD_ATTRIB_SMD for p in pads), 'a ball is not SMD'
assert all(p.GetShape() == pcbnew.PAD_SHAPE_CIRCLE for p in pads), 'a ball is not round'
assert {(p.GetSize().x, p.GetSize().y) for p in pads} == {(nm(0.32), nm(0.32))}, 'the balls differ'
assert not any(p.GetNumber() == 'A1' for p in pads), 'ball A1 is not depopulated'
held = {p.GetNumber(): p.GetNetname() for p in pads if p.GetNetname()}
assert held == BALL_NETS, f'KiCad holds nets {held}, wanted {BALL_NETS}'
for number, (dx, dy) in BALL_AT.items():
    pad = next(p for p in pads if p.GetNumber() == number)
    wanted = (nm(BGA_AT[0] + dx), nm(BGA_AT[1] + dy))
    assert (pad.GetPosition().x, pad.GetPosition().y) == wanted, f'ball {number} is not at {wanted}'
resistors = {
    (reference, pad.GetNumber()): pad.GetNetname()
    for reference in ('R1', 'R2')
    for pad in parts[reference].Pads()
}
assert resistors == {('R1', '1'): 'VCC', ('R1', '2'): 'GND', ('R2', '1'): 'GND', ('R2', '2'): 'VCC'}, (
    f'the resistors hold {resistors}'
)
assert not list(board.GetTracks()), 'the board holds a track'

# KiCad's own export of the saved board; only the root path atom is normalized.
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text, count = re.subn(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', dsn.read_text(), count=1)
assert count == 1, 'the root (pcb ...) atom was not as expected'
dsn.write_text(text)
for layer in ('F.Cu', 'In1.Cu', 'In2.Cu', 'B.Cu'):
    assert f'(layer {layer}\n' in text, f'the DSN lacks layer {layer}'
assert text.count('(type signal)') == 4, 'the DSN does not hold four signal layers'
assert re.search(r'\(wiring\s*\)', text), 'the DSN holds wiring'
assert re.search(rf'\(place U1 {nm(BGA_AT[0]) // 1000} {-nm(BGA_AT[1]) // 1000} front 0', text), (
    'U1 is not placed as written'
)
for net_name in ('VCC', 'GND'):
    block = re.search(rf'\(net {net_name}\s*\(pins([^)]*)\)', text)
    assert block, f'the DSN lacks net {net_name}'
    listed = set(block.group(1).split())
    wanted = {f'U1-{n}' for n, v in BALL_NETS.items() if v == net_name}
    assert wanted <= listed, f'net {net_name} lacks {sorted(wanted - listed)}'
    assert {p for p in listed if p.startswith('U1-')} == wanted, f'net {net_name} holds other balls'
print('padstacks', re.findall(r'\(padstack ("?[^\s)]+"?)', text))

# The saved board has no use for the project-local state file pcbnew writes beside it.
out.with_suffix('.kicad_prl').unlink(missing_ok=True)
