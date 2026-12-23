### `create_netclass` sets a class in the project KiCad holds (minor release)

Issue #1826. While KiCad holds the board, `create_netclass` no longer refuses: it sets
the class in the project KiCad holds with `SetNetClasses`, reads it back, and answers
with `source` `ipc` and `saved` false. KiCad writes the class to the `.kicad_pro` when it
saves the board or the PCB Editor closes. The class it sets, its creation defaults and
its refusals are those of the file write, which now answers with `source` `file`,
`saved` true and `fallback_reason`, why KiCad did not take the class
(`transport_unreachable` or `board_not_open`).

The `Default` class is still refused while KiCad holds the board, as `conflict`: the
file write completes a `Default` left incomplete, and KiCad 10 reads neither its
microvia sizes nor its line style from its API. Close the board, or change it in Board
Setup.

A KiCad that answers but serves no PCB Editor is now refused as `editor_unavailable`,
and one that rejects the call or is busy refuses too, as other live writes do; before,
the file was written unless the project was locked. Open the board in the PCB Editor,
or close KiCad, and retry.

`get_netclasses` reads the project file, so it shows a class set this way once KiCad
has saved it. `assign_net_to_class` still needs the board closed.
