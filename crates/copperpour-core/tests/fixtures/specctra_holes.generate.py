"""Generate a KiCad-authored fixture with stock non-plated holes on a rotated front, a rotated back and a hole-only footprint, with KiCad 10's pcbnew API.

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
out = fixtures / 'specctra_holes.kicad_pcb'
dsn = fixtures / 'specctra_holes.native-kicad-10.dsn'
board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))

# A hole clearance and a hole-to-hole minimum that differ from each other and
# from KiCad's 0.25 mm defaults, so the oracle shows which one grows the
# keep-out. SaveBoard writes them to specctra_holes.kicad_pro.
settings = board.GetDesignSettings()
settings.m_HoleClearance = pcbnew.FromMM(0.3)
settings.m_HoleToHoleMin = pcbnew.FromMM(0.4)


def add(library, name, reference, x_mm, y_mm, degrees, back):
    footprint = pcbnew.FootprintLoad(f'{footprints}/{library}.pretty', name)
    footprint.SetReference(reference)
    footprint.SetPosition(pcbnew.VECTOR2I_MM(x_mm, y_mm))
    footprint.SetOrientationDegrees(degrees)
    board.Add(footprint)
    if back:
        # pcbnew's F key.
        footprint.Flip(footprint.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
    return footprint


# SW1 on the front turned 90 degrees, SW2 on the back turned 30 degrees: each
# has a 4 mm centre hole and two 1.7 mm locating-peg holes, all unnumbered.
# H1 is a hole and nothing else, on the back.
add('Button_Switch_Keyboard', 'SW_Cherry_MX_1.00u_PCB', 'SW1', 91, 60, 90, False)
add('Button_Switch_Keyboard', 'SW_Cherry_MX_1.00u_PCB', 'SW2', 119, 60, 30, True)
add('MountingHole', 'MountingHole_3.2mm_M3', 'H1', 122, 38, 0, True)

pcbnew.SaveBoard(str(out), board)
subprocess.run([kicad_cli, 'pcb', 'upgrade', '--force', str(out)], check=True)
board = pcbnew.LoadBoard(str(out))
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text = dsn.read_text()
dsn.write_text(re.sub(r"^\(pcb \"[^\"\n]*\"\n", "(pcb board.dsn\n", text, count=1))
