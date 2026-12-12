### `import_jlcpcb_part` reports footprint conversion coverage (minor release)

Successful imports include `footprint_coverage.omissions`. Each entry groups
actual skipped source records by `record_type`, `source_layer_id`,
`source_layer_name`, `reason`, and `purpose`, with a source-record `count`.
Source layer IDs are strings. A missing ID or an unavailable name is null.
Empty declared layers do not produce entries. A track that writes several
segments still represents one source record. Omissions list records that are
not written. They do not grade written pads. A `PAD` record counts as
converted even when its pad is approximated: a polygon pad is written as a
rectangle, a slot length or a non-plated flag is not kept, and an unparsable
source coordinate or size is read as zero.

`unsupported_record` is a record type the importer does not convert, or a
track on layer 100 or 101 or a circle on layer 100, where only lead regions and
marking circles are written. `unsupported_geometry` is a layer-99 body region
that is not written as the body, or a layer-100 region outside the supported
lead artwork. `unmappable_layer` is a track or circle on a layer with no KiCad
destination. `malformed_record` is a record the importer cannot use: a track
whose points are all equal, a truncated circle, a truncated track on another
layer, a truncated layer-100 region, a layer-101 circle with unreadable
geometry, a pad with too few fields, or a hole without a usable position or
size. A truncated track or
unreadable track or circle geometry on a silkscreen or fabrication layer still
blocks the import with `plan_blocked`. `SVGNODE` 3D-model records
are not counted; `model_3d` reports the 3D model when `include_3d` is true.

The `purpose` field says what the record describes. `electrical` covers pads,
vias, and records on copper, paste, solder-mask, and multi-layer layers.
`mechanical` covers holes, non-plated regions, multi-layer regions (board
cutouts), and records on the board outline and mechanical layers. `artwork`
covers records on silkscreen, document, assembly, component shape, lead
shape, and polarity layers. Any other record is `unknown`.

A layer-99 body region counts as converted only when the footprint writer
reports that it wrote the body. A body region that is not written, including
one on a part whose copper pads are all on the back, is `unsupported_geometry`.

The `fallbacks` list names generated outlines in the saved footprint as the
import last verified it, after the footprint and graphics writes, with their
destination layer and reason. The optional 3D model is attached afterwards and
leaves these outlines alone; a concurrent edit of the file between the two
steps is not reflected. A `silkscreen` fallback is a generated silk outline on
`F.SilkS` or `B.SilkS` that no source silk replaced, with reason
`no_usable_source_silk`. A `fabrication_body` fallback is the generated
pad-based outline on `F.Fab` or `B.Fab`, with reason `no_source_body` when the
source has no layer-99 region and `unsupported_source_body` when its region is
not written. A null value means the saved geometry could not be inspected for
fallback reporting. Graphics write failures continue to report typed partial
or uncertain outcomes through `footprint_graphics`.
