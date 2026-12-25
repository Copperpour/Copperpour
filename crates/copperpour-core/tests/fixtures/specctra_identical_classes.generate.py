"""Generate #1880's identical-netclass Specctra fixture using KiCad 10 pcbnew.

Starts from `specctra_two_resistors.kicad_pcb` (nets GND and VCC) and adds the stock
`C_0603_1608Metric` at 0, 90, 180 and -90 degrees on the front (C101 to C104) and on
the back (C105 to C108). Puts GND in class `GND` and VCC in class `PWR_LOGIC`, whose
rules equal the Default class's, in memory only, and exports KiCad's own Specctra DSN.
The `other_via` DSN gives both classes a 0.8 / 0.4 mm via instead.
"""
from pathlib import Path
import os
import re
import subprocess
import pcbnew

fixtures = Path(__file__).resolve().parent
out = fixtures / 'specctra_identical_classes.kicad_pcb'
# KiCad's stock footprints: KICAD_FOOTPRINT_DIR, else the Linux install path.
footprints = Path(os.environ.get('KICAD_FOOTPRINT_DIR', '/usr/share/kicad/footprints'))

board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))
nets = {'1': board.FindNet('VCC'), '2': board.FindNet('GND')}
for index in range(8):
    capacitor = pcbnew.FootprintLoad(
        str(footprints / 'Capacitor_SMD.pretty'), 'C_0603_1608Metric')
    capacitor.SetReference(f'C{101 + index}')
    capacitor.SetPosition(pcbnew.VECTOR2I_MM(88 + 12 * (index % 4), 37 + 26 * (index // 4)))
    board.Add(capacitor)
    if index >= 4:
        capacitor.Flip(capacitor.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
    capacitor.SetOrientationDegrees((0, 90, 180, -90)[index % 4])
    for pad in capacitor.Pads():
        pad.SetNet(nets[pad.GetNumber()])
pcbnew.SaveBoard(str(out), board)
subprocess.run([os.environ.get('KICAD_CLI', 'kicad-cli'), 'pcb', 'upgrade', '--force', str(out)], check=True)



def export(dsn, via_diameter, via_drill):
    """Export KiCad's DSN with both classes using this via and the Default class's rules."""
    board = pcbnew.LoadBoard(str(out))
    settings = board.GetDesignSettings().m_NetSettings
    default = settings.GetDefaultNetclass()
    for name, net in (('GND', 'GND'), ('PWR_LOGIC', 'VCC')):
        netclass = pcbnew.NETCLASS(name)
        netclass.SetTrackWidth(default.GetTrackWidth())
        netclass.SetClearance(default.GetClearance())
        netclass.SetViaDiameter(pcbnew.FromMM(via_diameter))
        netclass.SetViaDrill(pcbnew.FromMM(via_drill))
        settings.SetNetclass(name, netclass)
        settings.SetNetclassPatternAssignment(net, name)
    settings.RecomputeEffectiveNetclasses()
    board.SynchronizeNetsAndNetClasses(True)
    assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
    text = dsn.read_text()
    dsn.write_text(re.sub(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', text, count=1))


export(fixtures / 'specctra_identical_classes.native-kicad-10.dsn', 0.6, 0.3)
export(fixtures / 'specctra_identical_classes.other_via.native-kicad-10.dsn', 0.8, 0.4)
# Loading the board writes project files of defaults, which the fixture does not need.
for suffix in ('.kicad_pro', '.kicad_prl'):
    out.with_suffix(suffix).unlink(missing_ok=True)
