### `import_jlcpcb_part` preserves lead artwork and component markings (patch release)

A solid, net-less layer-100 (`LeadShapeLayer`) `SOLIDREGION` that traces one
simple straight-sided contour becomes a filled polygon on KiCad `User.4`,
with no outline stroke. The contour uses absolute `M` and `L` segments and a
closing `Z`, with at most 64 points; repeated points are dropped. Layer-101
(`ComponentPolarityLayer` or `ComponentMarkingLayer`) circles become unfilled
circles on `User.5` with their source radius and stroke.

KiCad's native EasyEDA importer maps layer 100 to `User.4` and layer 101 to
`User.5`
([`LayerToKi`](https://gitlab.com/kicad/code/kicad/-/blob/master/pcbnew/pcb_io/easyeda/pcb_io_easyeda_parser.cpp)).
Copperpour uses the same layers, which keeps the artwork off copper, paste,
mask, silkscreen, fabrication, and board-outline layers. KiCad draws such a
region as a filled zone; Copperpour writes a filled footprint polygon, as for
its other footprint graphics.

Marking circles are not silkscreen, so they do not replace the generated silk
outline. A marking circle with unreadable geometry is skipped and reported as
`malformed_record` in `footprint_coverage` instead of blocking the import.

EasyEDA distinguishes a solid region's fill, the No Solid cutout, and a
physical board cutout. The layer-100 cutouts in the C19189036 socket overlap
lead artwork, and in C6186 they run from the body edge to the solid lead ends,
which they meet or overlap. The EasyEDA documentation does not say how
cutouts on these footprint artwork layers combine with solid regions, so
cutouts are skipped and reported as `unsupported_geometry` in
`footprint_coverage`, as are curved, multi-contour, self-intersecting, and
net-bearing regions. Tracks on either layer and circles on layer 100 are
skipped and reported as `unsupported_record`. See the
[EasyEDA solid region guide](https://docs.easyeda.com/en/PCB/Solid-Region/).

Reimport the part to refresh its library artwork.
