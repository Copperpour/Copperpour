### Wire tools refuse coincident snapped endpoints (patch release)

`add_wire` and `batch_add_wire` return `invalid_argument` when a segment's endpoints
snap to the same point on the 1.27 mm grid. No schematic changes are written, even if
other segments in the batch are valid. Adjust the endpoints so they snap to different
points. For `batch_add_wire`, the error names the segment by its zero-based index
in `wires`.
