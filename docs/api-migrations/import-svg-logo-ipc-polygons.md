### `import_svg_logo` creates one board polygon per SVG polygon over live IPC (patch release)

Over live KiCad IPC, `import_svg_logo` previously packed every flattened SVG polygon into
a single `BoardGraphicShape` `PolySet`. KiCad's `PCB_SHAPE` only keeps the first outline
of a `PolySet` (observed on KiCad 10.0.8), so multi-polygon SVGs silently dropped every
polygon after the first while still reporting the full `polygon_count`.

`import_svg_logo` now sends one `BoardGraphicShape` per polygon in a single
`CreateItems` batch inside one KiCad commit, matching the file fallback's one
`gr_poly` per polygon. All parsed polygons are created on the live board, and if
KiCad rejects or omits any item in the batch, the whole commit is dropped: the
call fails with `handler_error` reporting how many items KiCad's reply created,
no polygon from that call stays on the live board, and the saved board file is
not modified. Callers can remove single-polygon SVG splitting workarounds.
