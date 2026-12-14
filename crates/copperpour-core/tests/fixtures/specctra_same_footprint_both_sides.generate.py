"""Generate a KiCad-authored fixture with the same footprint on both sides, with KiCad 10's pcbnew API."""
from pathlib import Path
import os
import re
import subprocess
import pcbnew

fixtures = Path(__file__).resolve().parent
out = fixtures / 'specctra_same_footprint_both_sides.kicad_pcb'
dsn = fixtures / 'specctra_same_footprint_both_sides.native-kicad-10.dsn'
board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))
# KiCad's stock footprints: KICAD10_FOOTPRINT_DIR, else the Linux install path.
footprints = Path(os.environ.get('KICAD10_FOOTPRINT_DIR', '/usr/share/kicad/footprints'))
nets = {name: board.FindNet(name) for name in ('VCC', 'GND')}


def add_dpak(reference, name, x_mm, y_mm):
    """Add a stock TO-252-2 footprint with pin 1 on VCC and tab 2 on GND."""
    dpak = pcbnew.FootprintLoad(str(footprints / 'Package_TO_SOT_SMD.pretty'), name)
    dpak.SetReference(reference)
    dpak.SetPosition(pcbnew.VECTOR2I_MM(x_mm, y_mm))
    board.Add(dpak)
    for pad in dpak.Pads():
        if pad.GetNumber() == '1':
            pad.SetNet(nets['VCC'])
        elif pad.GetNumber() == '2':
            pad.SetNet(nets['GND'])
    return dpak


# U1 on the front and U2 flipped to the bottom, both using TO-252-2. KiCad's
# native DSN names the first image `TO-252-2` and the flipped copy
# `TO-252-2::1` (#462).
add_dpak('U1', 'TO-252-2', 120, 40)
u2 = add_dpak('U2', 'TO-252-2', 118, 60)
u2.Flip(u2.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)

pcbnew.SaveBoard(str(out), board)
subprocess.run(['kicad-cli', 'pcb', 'upgrade', '--force', str(out)], check=True)
board = pcbnew.LoadBoard(str(out))
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text = dsn.read_text()
dsn.write_text(re.sub(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', text, count=1))
