"""Generate a KiCad-authored fixture of pin turns that are rounding noise, with KiCad 10's pcbnew API."""
from pathlib import Path
import os
import re
import subprocess
import pcbnew

fixtures = Path(__file__).resolve().parent
out = fixtures / 'specctra_pin_turn_residue.kicad_pcb'
dsn = fixtures / 'specctra_pin_turn_residue.native-kicad-10.dsn'
board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))
# KiCad's stock footprints: KICAD10_FOOTPRINT_DIR, else the Linux install path.
footprints = Path(os.environ.get('KICAD10_FOOTPRINT_DIR', '/usr/share/kicad/footprints'))
nets = {name: board.FindNet(name) for name in ('VCC', 'GND')}

for reference, x_mm, back, degrees, pad_degrees in [
    ('R3', 104, False, -91.335421355, 0),
    ('R4', 110, True, -96.75928453881639, 0),
    ('R5', 116, True, -74.18462899373655, 0),
    ('R6', 122, True, 172.1603207, 100.0005),
]:
    resistor = pcbnew.FootprintLoad(str(footprints / 'Resistor_SMD.pretty'), 'R_1206_3216Metric')
    resistor.SetReference(reference)
    resistor.SetPosition(pcbnew.VECTOR2I_MM(x_mm, 40))
    board.Add(resistor)
    for pad in resistor.Pads():
        pad.SetOrientationDegrees(pad_degrees)
        pad.SetNet(nets['VCC'] if pad.GetNumber() == '1' else nets['GND'])
    if back:
        resistor.Flip(resistor.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
    resistor.SetOrientationDegrees(degrees)

pcbnew.SaveBoard(str(out), board)
subprocess.run(['kicad-cli', 'pcb', 'upgrade', '--force', str(out)], check=True)
board = pcbnew.LoadBoard(str(out))
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text = dsn.read_text()
dsn.write_text(re.sub(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', text, count=1))
for suffix in ('.kicad_pro', '.kicad_prl'):
    out.with_suffix(suffix).unlink(missing_ok=True)
