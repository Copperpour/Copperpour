"""Generate #1324's fractional net-class Specctra fixture using KiCad 10 pcbnew.

Starts from `specctra_two_resistors.kicad_pcb` (nets GND and VCC). Sets the
Default net class to 6 mil (0.1524 mm) track width and clearance, and adds a
`Power` class with an 8 mil (0.2032 mm) track width, 6 mil clearance and the
Default class's via, assigned to VCC, in memory only, and exports KiCad's own
Specctra DSN; the board file is not saved.
"""
from pathlib import Path
import re
import pcbnew

fixtures = Path(__file__).resolve().parent
dsn = fixtures / 'specctra_fractional_rules.native-kicad-10.dsn'

board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors.kicad_pcb'))

settings = board.GetDesignSettings().m_NetSettings
default = settings.GetDefaultNetclass()
default.SetTrackWidth(pcbnew.FromMM(0.1524))
default.SetClearance(pcbnew.FromMM(0.1524))
power = pcbnew.NETCLASS('Power')
power.SetTrackWidth(pcbnew.FromMM(0.2032))
power.SetClearance(pcbnew.FromMM(0.1524))
power.SetViaDiameter(default.GetViaDiameter())
power.SetViaDrill(default.GetViaDrill())
settings.SetNetclass('Power', power)
settings.SetNetclassPatternAssignment('VCC', 'Power')
settings.RecomputeEffectiveNetclasses()
board.SynchronizeNetsAndNetClasses(True)

assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
text = dsn.read_text()
dsn.write_text(re.sub(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', text, count=1))
