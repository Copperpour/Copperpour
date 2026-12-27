"""Generate the #1936 board and native DSN with KiCad 10's pcbnew API."""
from pathlib import Path
import os
import re
import subprocess

import pcbnew

fixtures = Path(__file__).resolve().parent
board = pcbnew.LoadBoard(str(fixtures / "specctra_two_resistors.kicad_pcb"))
footprint = next(fp for fp in board.GetFootprints() if fp.GetReference() == "R1")
for pad in footprint.Pads():
    pad.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_ROUNDRECT)
    pad.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(1_000_000, 1_000_000))
    pad.SetRoundRectRadiusRatio(pcbnew.F_Cu, {"1": 0.2502, "2": 0.2507}[pad.GetNumber()])

out = fixtures / "specctra_fractional_roundrect_radius.kicad_pcb"
dsn = fixtures / "specctra_fractional_roundrect_radius.native-kicad-10.dsn"
pcbnew.SaveBoard(str(out), board)
subprocess.run([os.environ.get("KICAD_CLI", "kicad-cli"), "pcb", "upgrade", "--force", str(out)], check=True)
board = pcbnew.LoadBoard(str(out))
assert pcbnew.ExportSpecctraDSN(board, str(dsn))
dsn.write_text(re.sub(r'^\(pcb "[^"\n]*"\n', "(pcb board.dsn\n", dsn.read_text(), count=1))
