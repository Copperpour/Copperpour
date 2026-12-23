"""Write footprint_locked_rule_area_kicad10.kicad_pcb.

Run with KiCad's own Python (pcbnew 10.0), from this directory:

    python3 footprint_locked_rule_area_kicad10.generate.py

It loads zone_stitching_footprint_keepout_kicad10.kicad_pcb, locks the one
rule area footprint MK1 owns (ZONE::SetLocked) and saves the board with
pcbnew. Nothing else on the board is touched.
"""

import os
import shutil
import tempfile

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE = os.path.join(HERE, "zone_stitching_footprint_keepout_kicad10.kicad_pcb")
TARGET = os.path.join(HERE, "footprint_locked_rule_area_kicad10.kicad_pcb")

board = pcbnew.LoadBoard(SOURCE)
zones = list(board.FindFootprintByReference("MK1").Zones())
assert len(zones) == 1 and zones[0].GetIsRuleArea(), zones
zones[0].SetLocked(True)
# As for the source board: save in a scratch directory and copy only the
# board, so no default .kicad_pro is kept and KiCad's defaults apply.
with tempfile.TemporaryDirectory() as scratch:
    saved = os.path.join(scratch, os.path.basename(TARGET))
    pcbnew.SaveBoard(saved, board)
    shutil.copyfile(saved, TARGET)
