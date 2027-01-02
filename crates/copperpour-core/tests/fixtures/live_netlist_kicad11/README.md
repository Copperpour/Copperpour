# `live_netlist_kicad11`

Recorded `kiapi.schematic.commands.SchematicNetlistResponse` protobuf bytes from KiCad
11.0.0-rc1 (`kicad-cli api-server` on Linux).

## How they were recorded

Each `.ipc.bin` file is the response to `GetSchematicNetlist` with `types: [KOT_SCH_PIN]`,
with its `document` field removed so no local directory path is stored.

## Files

- `channels_renamed.ipc.bin`: recorded from `../project_connectivity_kicad10/channels.kicad_sch`
  after renaming global label `B` on the Gate sheet (`gate.kicad_sch`) to `C` over the API
  (`UpdateItems`) without saving. Its nets match `../project_connectivity_kicad10/after.xml`.
- `pin_map.ipc.bin`: recorded from `../project_pin_map_kicad11/pin_map.kicad_sch`,
  unchanged. Matches `../project_pin_map_kicad11/pin_map.xml` once the pin maps are applied.
- `complex_hierarchy.ipc.bin`: recorded from
  `../project_ownership/complex_hierarchy.kicad_sch`, unchanged. It places
  `ampli_ht.kicad_sch` twice.

## SHA-256

| File | SHA-256 |
| --- | --- |
| `channels_renamed.ipc.bin` | `c642854e31c9ac00b6563f8932bbee4dc6207aa26c3447645fbc983e0b51e27c` |
| `complex_hierarchy.ipc.bin` | `3ef7851793c70cb5e4c62f17cac2ace1d140f5b18ba011f7fef279d491327852` |
| `pin_map.ipc.bin` | `80e9924e3b5c833786f2a9ce9df91ccacea8abdb05643e95e46d056013ba5c1a` |
