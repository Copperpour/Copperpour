"""Generate #1996's locked-track-width Specctra fixture using KiCad 10 pcbnew.

Starts from `specctra_two_resistors_locked.kicad_pcb`. Sets its locked track to 6 mil
(0.1524 mm) and adds two locked GND tracks on B.Cu from its via, of widths that need the
nanometre (0.15245 mm) and more than KiCad's six printed figures (1.234567 mm). Saves the
board and exports KiCad's own Specctra DSN of it.
"""
from pathlib import Path
import re
import pcbnew

fixtures = Path(__file__).resolve().parent
stem = 'specctra_two_resistors_locked_fractional_width'
saved = fixtures / f'{stem}.kicad_pcb'
dsn = fixtures / f'{stem}.native-kicad-10.dsn'

board = pcbnew.LoadBoard(str(fixtures / 'specctra_two_resistors_locked.kicad_pcb'))
track = next(item for item in board.GetTracks() if item.GetClass() == 'PCB_TRACK')
track.SetWidth(pcbnew.FromMM(0.1524))
for end, width_mm in (((105, 55), 0.15245), ((110, 50), 1.234567)):
    added = pcbnew.PCB_TRACK(board)
    added.SetStart(pcbnew.VECTOR2I_MM(105, 50))
    added.SetEnd(pcbnew.VECTOR2I_MM(*end))
    added.SetWidth(pcbnew.FromMM(width_mm))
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
