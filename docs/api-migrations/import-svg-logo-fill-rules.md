### `import_svg_logo` keeps compound-path holes and refuses fills it cannot keep (patch release)

`import_svg_logo` used to write every contour of an SVG path as its own solid
polygon, so letter counters and cutouts came out filled. It now paints each
path by its `fill-rule` (`nonzero` by default, or `evenodd`), on both the saved
file and live KiCad. Separate paths never cut into each other.

- A `nonzero` path whose contours all wind the same way paints their union, so
  its contours are written as before, one polygon each.
- Otherwise contours nest: a contour that ends the fill is a hole, and a
  contour inside a hole is painted again. Each painted region becomes one
  polygon, its holes joined to its outline by zero-width cuts, the way KiCad's
  own graphics import writes them. `polygon_count` counts these polygons, so a
  square with a hole is now one polygon, not two.

Contours that enclose no area (a line, for example) paint nothing and are no
longer written; an SVG with nothing else is refused as having no fillable
paths, with a message that now says only paths enclosing an area are imported.

These paths are now refused with `invalid_argument` on `svg`, naming the path,
before anything is written to the file or sent to KiCad: a path with a contour
that crosses itself or has touching lobes that do not form an outline and an
opposite-winding hole, and,
outside the same-winding `nonzero` case, a path whose contours cross, overlap
along touching edges, or coincide. Union such a path
in the SVG editor (Path > Union in Inkscape, Pathfinder > Unite in
Illustrator), which removes the overlaps and keeps the holes, and import again.
