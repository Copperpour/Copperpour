### Navigation preserves dots in project names (patch release)

`resolve_navigation_target`, `resolve_cross_probe_target`, and the saved-target
check for `mutate_editor_selection` now look up `rev1.2.kicad_pro` for project
`rev1.2`. Continue passing the full bare `project_name`, without `.kicad_pro`.
