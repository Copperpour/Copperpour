"""Generate a KiCad-authored board with stock custom-shape pads, and KiCad's own Specctra DSN of it, with KiCad 10's pcbnew API.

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
out = fixtures / 'specctra_custom_pads.kicad_pcb'
dsn = fixtures / 'specctra_custom_pads.native-kicad-10.dsn'
board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))


def add(library, name, reference, x_mm, y_mm, degrees, nets, back=False):
    footprint = pcbnew.FootprintLoad(f'{footprints}/{library}.pretty', name)
    footprint.SetReference(reference)
    footprint.SetPosition(pcbnew.VECTOR2I_MM(x_mm, y_mm))
    footprint.SetOrientationDegrees(degrees)
    board.Add(footprint)
    if back:
        # pcbnew's F key.
        footprint.Flip(footprint.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
    for pad in footprint.Pads():
        if pad.GetNumber() in nets:
            pad.SetNet(board.FindNet(nets[pad.GetNumber()]))
    return footprint


# MIC1: a bottom-port MEMS microphone whose pad 3 is a GND ring, one stroked
# circle primitive around the sound hole, which is a non-plated hole. U1: a VQFN
# whose corner pads are custom polygons of one anchor size and different shapes.
# MIC2: the same microphone on the back, whose primitives KiCad stores mirrored.
add('Sensor_Audio', 'InvenSense_ICS-43434-6_3.5x2.65mm', 'MIC1', 95, 40, 90, {'3': 'GND', '1': 'VCC'})
add('Sensor_Audio', 'InvenSense_ICS-43434-6_3.5x2.65mm', 'MIC2', 95, 60, 0, {'3': 'GND', '1': 'VCC'},
    back=True)
add('Package_DFN_QFN', 'VQFN-20-1EP_3x3mm_P0.45mm_EP1.55x1.55mm', 'U1', 115, 40, 0,
    {'1': 'VCC', '5': 'GND'})

pcbnew.SaveBoard(str(out), board)
subprocess.run([kicad_cli, 'pcb', 'upgrade', '--force', str(out)], check=True)
board = pcbnew.LoadBoard(str(out))
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text = dsn.read_text()
dsn.write_text(re.sub(r"^\(pcb \"[^\"\n]*\"\n", "(pcb board.dsn\n", text, count=1))
