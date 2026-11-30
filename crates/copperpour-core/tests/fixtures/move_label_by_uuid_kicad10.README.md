# Move one label by UUID

Created with Copperpour's schematic wiring tools and saved with KiCad 10.0.8
using `kicad-cli sch upgrade --force move-label-by-uuid.kicad_sch`.

One horizontal wire joins the two `SIG_TEST` global labels. The input label at
(50.8, 50.8) has rotation 180 and carries an `Intersheetrefs` field. The output label
at (76.2, 50.8) is the same-name peer. Move the input label to (63.5, 50.8)
to exercise a position on the same wire. `J1` is the only symbol: pin 1 makes
the `SIG_TEST` entry in KiCad's exported netlist observable. The separate
`SHEET_TEST` and `LOCAL_TEST` labels exercise the hierarchical shape and the
absence of a shape on a local label.
