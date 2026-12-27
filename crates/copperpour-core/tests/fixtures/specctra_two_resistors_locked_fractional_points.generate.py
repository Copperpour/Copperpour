"""Generate #1998's locked-routing-position Specctra fixture using KiCad 10 pcbnew.

Starts from `specctra_two_resistors_locked.kicad_pcb`. Moves the end of its locked track and
its locked via to (95.1236, 50.0476) mm, and adds a locked GND track on B.Cu from there to
(104.98765, 49.87654) mm, whose points need more than KiCad's six printed figures. Saves the
board and exports KiCad's own Specctra DSN of it.
"""
from pathlib import Path
import re
import pcbnew

fixtures = Path(__file__).resolve().parent
stem = 'specctra_two_resistors_locked_fractional_points'
saved = fixtures / f'{stem}.kicad_pcb'
dsn = fixtures / f'{stem}.native-kicad-10.dsn'

board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors_locked.kicad_pcb'))
joint = pcbnew.VECTOR2I_MM(95.1236, 50.0476)
track = next(item for item in board.GetTracks() if item.GetClass() == 'PCB_TRACK')
track.SetEnd(joint)
via = next(item for item in board.GetTracks() if item.GetClass() == 'PCB_VIA')
via.SetPosition(joint)
added = pcbnew.PCB_TRACK(board)
added.SetStart(joint)
added.SetEnd(pcbnew.VECTOR2I_MM(104.98765, 49.87654))
added.SetWidth(track.GetWidth())
added.SetLayer(pcbnew.B_Cu)
added.SetNet(track.GetNet())
added.SetLocked(True)
board.Add(added)
assert pcbnew.SaveBoard(str(saved), board), 'SaveBoard failed'

board = pcbnew.LoadBoard(str(saved))
assert pcbnew.ExportSpecctraDSN(board, str(dsn)), 'ExportSpecctraDSN failed'
for extra in ('kicad_pro', 'kicad_prl'):
    (fixtures / f'{stem}.{extra}').unlink(missing_ok=True)
text = dsn.read_text()
dsn.write_text(re.sub(r'^\(pcb "?[^"\n]*"?\n', '(pcb board.dsn\n', text, count=1))
