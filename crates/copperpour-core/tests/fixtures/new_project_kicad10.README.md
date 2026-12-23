# The board of a new project

`new_project_kicad10.kicad_pcb` is the board KiCad 10.0.9 wrote for a new
project, not edited since: File > New Project in the project manager, with the
default template, which holds no board. `KICAD_MANAGER_FRAME::CreateNewProject`
(`kicad/kicad_manager_frame.cpp`) then writes this stub. The board editor was
never opened on it.

The stub has no `(layers)` table. KiCad loads it with its default layers.
