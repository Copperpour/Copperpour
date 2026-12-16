"""Generate a KiCad-authored board with stock rectangular pads of an odd micrometre size, and KiCad's own Specctra DSN of it, with KiCad 10's pcbnew API.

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
out = fixtures / 'specctra_odd_rect_pads.kicad_pcb'
dsn = fixtures / 'specctra_odd_rect_pads.native-kicad-10.dsn'
board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))

# A bottom-port MEMS microphone with 0.725 x 0.522 mm rectangular pads and a
# custom-shape ground ring (pad 3).
footprint = pcbnew.FootprintLoad(f'{footprints}/Sensor_Audio.pretty', 'Knowles_LGA-5_3.5x2.65mm')
footprint.SetReference('MIC1')
footprint.SetPosition(pcbnew.VECTOR2I_MM(95, 40))
board.Add(footprint)
nets = {'1': 'VCC', '3': 'GND'}
for pad in footprint.Pads():
    if pad.GetNumber() in nets:
        pad.SetNet(board.FindNet(nets[pad.GetNumber()]))

pcbnew.SaveBoard(str(out), board)
subprocess.run([kicad_cli, 'pcb', 'upgrade', '--force', str(out)], check=True)
board = pcbnew.LoadBoard(str(out))
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text = dsn.read_text()
dsn.write_text(re.sub(r"^\(pcb \"[^\"\n]*\"\n", "(pcb board.dsn\n", text, count=1))
