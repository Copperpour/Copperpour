### `import_svg_logo` applies SVG transforms and viewBox scaling (patch release)

`import_svg_logo` read each path's coordinates without the transforms that apply to
them. Group and path `transform` attributes and a nonzero viewBox origin were ignored,
and an SVG whose viewBox is scaled to its width and height, as when those are given in
`mm` or `pt`, came out at the wrong size. Each path now goes through its resolved
transform, which includes those transforms and the viewBox mapping, before scaling:
`width_mm` sets the width in millimetres of the SVG's viewport, whatever its units, and
`x` and `y` place the viewport's top-left corner. Outlines are not clipped to the
viewport. A path whose resolved transform is the identity, as in an SVG with no
transforms and either no viewBox or one that starts at 0,0 and matches its pixel size,
is placed as before. The response is unchanged and still echoes the requested
`width_mm`. The tool adds graphics rather than replacing them, so to correct artwork
imported before, delete it with `delete_graphics` and import it again.
