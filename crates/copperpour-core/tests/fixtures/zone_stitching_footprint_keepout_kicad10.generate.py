"""Write zone_stitching_footprint_keepout_kicad10.kicad_pcb.

Run with KiCad's own Python (pcbnew 10.0), from this directory:

    /Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
        zone_stitching_footprint_keepout_kicad10.generate.py

It loads zone_stitching_kicad10.kicad_pcb, places the stock footprint
Symbol:LayerMarker_2_3.81x2.54mm_TextH1mm_P1.27mm (the byte-for-byte copy in
rule_areas_layer_marker_kicad10.kicad_mod) as MK1 at (123.73, 60.6) mm, 0 deg,
on F.Cu, and saves the board with pcbnew. Placing a footprint does not refill
zones, so the fills are the source board's, as a board is between placing a
footprint and the next refill.
"""

import os
import shutil
import tempfile

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE = os.path.join(HERE, "zone_stitching_kicad10.kicad_pcb")
TARGET = os.path.join(HERE, "zone_stitching_footprint_keepout_kicad10.kicad_pcb")
FOOTPRINT = os.path.join(HERE, "rule_areas_layer_marker_kicad10.kicad_mod")

board = pcbnew.LoadBoard(SOURCE)
with tempfile.TemporaryDirectory() as scratch:
    library = os.path.join(scratch, "Symbol.pretty")
    os.mkdir(library)
    name = "LayerMarker_2_3.81x2.54mm_TextH1mm_P1.27mm"
    shutil.copy(FOOTPRINT, os.path.join(library, name + ".kicad_mod"))
    footprint = pcbnew.FootprintLoad(library, name)
footprint.SetFPID(pcbnew.LIB_ID("Symbol", name))
footprint.SetReference("MK1")
footprint.SetPosition(pcbnew.VECTOR2I(pcbnew.FromMM(123.73), pcbnew.FromMM(60.6)))
footprint.SetOrientationDegrees(0)
board.Add(footprint)
# SaveBoard also writes a default .kicad_pro (and .kicad_prl) beside the
# board. Save in a scratch directory and copy only the board: like the source
# board, the fixture has no project, so KiCad's defaults apply, and a project
# already beside the fixture is left alone.
with tempfile.TemporaryDirectory() as scratch:
    saved = os.path.join(scratch, os.path.basename(TARGET))
    pcbnew.SaveBoard(saved, board)
    shutil.copyfile(saved, TARGET)
