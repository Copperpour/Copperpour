"""Generate a KiCad-authored board with pads whose sizes are not whole micrometres, and KiCad's own Specctra DSN of it, with KiCad 10's pcbnew API.

KICAD_FOOTPRINT_DIR and KICAD_CLI override the Linux defaults below (on macOS:
/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints and
/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli).
"""
from pathlib import Path
import os
import re
import subprocess
import pcbnew

fixtures = Path(__file__).resolve().parent
footprints = os.environ.get('KICAD_FOOTPRINT_DIR', '/usr/share/kicad/footprints')
kicad_cli = os.environ.get('KICAD_CLI', 'kicad-cli')
out = fixtures / 'specctra_fractional_pad_sizes.kicad_pcb'
dsn = fixtures / 'specctra_fractional_pad_sizes.native-kicad-10.dsn'
board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))

# Reference, shape, and each pad's (x, y) size in nanometres.
cases = [
    ('C1', pcbnew.PAD_SHAPE_RECT, [(900400, 950600), (900400, 950600)]),
    # Both round to 900 x 951 um.
    ('C2', pcbnew.PAD_SHAPE_RECT, [(900100, 950600), (900300, 950600)]),
    ('C3', pcbnew.PAD_SHAPE_OVAL, [(900400, 950600), (950600, 900400)]),
    # KiCad prints the second to six figures.
    ('C4', pcbnew.PAD_SHAPE_CIRCLE, [(900400, 900400), (1234567, 1234567)]),
    # Both round to 900 x 951 um.
    ('C5', pcbnew.PAD_SHAPE_ROUNDRECT, [(900100, 950600), (900300, 950600)]),
    # The path ends at 210.1775 um: KiCad 10 prints 210.177, KiCad 11 210.1775.
    ('C6', pcbnew.PAD_SHAPE_OVAL, [(385800, 806155), (385800, 806155)]),
]
for index, (reference, shape, sizes) in enumerate(cases):
    footprint = pcbnew.FootprintLoad(f'{footprints}/Capacitor_SMD.pretty', 'C_0603_1608Metric')
    footprint.SetReference(reference)
    footprint.SetPosition(pcbnew.VECTOR2I_MM(84 + 8 * index, 40))
    board.Add(footprint)
    for pad, size, net in zip(footprint.Pads(), sizes, ('VCC', 'GND')):
        pad.SetShape(pcbnew.F_Cu, shape)
        pad.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(*size))
        pad.SetNet(board.FindNet(net))

pcbnew.SaveBoard(str(out), board)
subprocess.run([kicad_cli, 'pcb', 'upgrade', '--force', str(out)], check=True)
board = pcbnew.LoadBoard(str(out))
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text = dsn.read_text()
dsn.write_text(re.sub(r"^\(pcb \"[^\"\n]*\"\n", "(pcb board.dsn\n", text, count=1))
