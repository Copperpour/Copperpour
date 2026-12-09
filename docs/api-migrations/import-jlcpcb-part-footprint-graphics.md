### `import_jlcpcb_part` writes supported footprint graphics (patch release)

Supported EasyEDA tracks and circles are written to their mapped front silk,
back silk, or fabrication layers with source coordinates and stroke widths.
A source silk batch atomically replaces the generated outline and pin-one
marker on its layer. Generated silk remains until that layer's source batch
is written. Fabrication graphics are appended and the courtyard is retained.

A failed graphics batch now returns an MCP error with the original error kind.
`imported` identifies the saved symbol and footprint paths.
`footprint_graphics` names the write stage, failed layer, confirmed earlier
layers and unattempted layers. Its `status` is `partial` for a refused graphics
batch or `uncertain` when the replacement could not be verified and the error
kind is `mutation_outcome_uncertain`. Library registration, model import, and
schematic placement have yet to run. Inspect the reported files before retrying.

Invalid geometry in a supported graphics batch, including a track on a mapped
layer that ends before its points, returns `plan_blocked` before library
creation or replacement. Graphics batches advance from the verified
footprint revision, so an intervening save produces a conflict.
