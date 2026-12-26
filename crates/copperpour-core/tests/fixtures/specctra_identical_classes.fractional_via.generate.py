"""Export KiCad 10's Specctra DSN of `specctra_identical_classes.kicad_pcb` with vias whose
sizes are not whole micrometres (#1935), and import Freerouting's session of it.

Run `specctra_identical_classes.generate.py` first for the board. Both classes get a
0.8004 / 0.4002 mm via and the Default class, which no net uses, a 0.6004 / 0.3002 mm one,
in memory only. With a session path, imports that session into the board instead and saves
it as the `applied` board. With `--odd` first, both classes get a 0.8005 / 0.4002 mm via, whose
diameter is an odd number of the DSN's 0.1 um steps, and the files are the `odd_via` ones.
"""
from pathlib import Path
import re
import sys
import pcbnew

arguments = sys.argv[1:]
odd = arguments[:1] == ['--odd']
session = arguments[1:] if odd else arguments
fixtures = Path(__file__).resolve().parent
board_path = fixtures / 'specctra_identical_classes.kicad_pcb'
kind = 'odd_via' if odd else 'fractional_via'
stem = f'specctra_identical_classes.{kind}.native-kicad-10'

board = pcbnew.LoadBoard(str(board_path))
settings = board.GetDesignSettings().m_NetSettings
default = settings.GetDefaultNetclass()
default.SetViaDiameter(600400)
default.SetViaDrill(300200)
for name, net in (('GND', 'GND'), ('PWR_LOGIC', 'VCC')):
    netclass = pcbnew.NETCLASS(name)
    netclass.SetTrackWidth(default.GetTrackWidth())
    netclass.SetClearance(default.GetClearance())
    netclass.SetViaDiameter(800500 if odd else 800400)
    netclass.SetViaDrill(400200)
    settings.SetNetclass(name, netclass)
    settings.SetNetclassPatternAssignment(net, name)
settings.RecomputeEffectiveNetclasses()
board.SynchronizeNetsAndNetClasses(True)

if session:
    assert pcbnew.ImportSpecctraSES(board, session[0]), 'ImportSpecctraSES failed'
    pcbnew.SaveBoard(str(fixtures / f'{stem}.applied.kicad_pcb'), board)
else:
    dsn = fixtures / f'{stem}.dsn'
    assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
    text = dsn.read_text()
    dsn.write_text(re.sub(r'^\(pcb "[^"\n]*"\n', '(pcb board.dsn\n', text, count=1))
# Loading the board writes project files of defaults, which the fixture does not need.
applied = fixtures / f'{stem}.applied.kicad_pcb'
for path in (board_path, applied):
    for suffix in ('.kicad_pro', '.kicad_prl'):
        path.with_suffix(suffix).unlink(missing_ok=True)
