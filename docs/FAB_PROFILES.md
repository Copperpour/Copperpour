# Fab capability profiles

A fab capability profile is a file of what a fab house can build. The built-in ones are
in `crates/copperpour-tools-fab/src/fab/capability/`. To measure a board against your own
fab's limits, write one and pass it as
`audit_manufacturing(board="…", profile_path="my_fab.toml")`.

[`examples/fab_profile.example.toml`](../examples/fab_profile.example.toml) is a whole
file to start from; its fab and its figures are made up.

## The file

TOML (`.toml`) or JSON (`.json`) with the same keys.

| Key | |
|---|---|
| `schema_version` | `1` |
| `id` | The profile's name in the answer. |
| `fab_house` | The fab, as findings name it. |
| `copper_layers` | Optional. The one layer count the profile is for; any other board is refused. |
| `source` | Optional table of texts, returned as they are: `page`, `doc`, `read` (when the page was read, in quotes), `board` (the boards it is for). |
| `limits` | One list of rows for each limit, at least one. |

A row is a figure and the boards it is for:

| Key | |
|---|---|
| `min_mm` | The minimum, in mm. |
| `max_copper_layers` | Optional. For boards of up to this many copper layers. |
| `max_copper_weight_oz` | Optional. For copper up to this weight. |
| `solder_mask_colors` | Optional, for `solder_mask_bridge` only. Any of `Green`, `Red`, `Yellow`, `Blue`, `Purple`, `Black`, `White`. |
| `source` | Optional. What the fab publishes, returned as the check's `limit_source`. |

The first row whose conditions the board meets gives the limit, so a row without
conditions comes last:

```toml
[[limits.track_width]]
min_mm = 0.1
max_copper_weight_oz = 1

[[limits.track_width]]
min_mm = 0.2
```

## The limits

| Limit | Compared with |
|---|---|
| `track_width` | The project's minimum track width rule, not the tracks. |
| `hole_to_hole` | The web between any two holes. |
| `via_hole_to_hole` | The web between two vias, in place of `hole_to_hole`. |
| `hole_to_edge` | The web between a hole and the board's edge. |
| `solder_mask_bridge` | The mask left between two openings. |
| `silkscreen_line_width` | Lines and text strokes. |
| `silkscreen_text_height` | Text. |
| `clearance`, `drill_diameter`, `annular_width` | Nothing yet: each is accepted and reported in `not_measured`. KiCad's DRC checks them against the project's rules. |

[The JLCPCB 2-layer profile](JLCPCB_2_LAYER_PROFILE.md) describes how each check measures.

- **Copper weight** is the stackup's: the heaviest copper layer, or the heavier outer one
  for solder mask and silkscreen. 0.035 mm is 1 oz, and a layer up to a tenth over a
  weight still counts as that weight. A board whose stackup does not give every copper
  layer a thickness is taken as 1 oz.
- **Solder mask colour** is `solder_mask_color`, else each side's in the stackup. A name
  with "black" or "white" in it counts as that colour. One that is not set, or that is
  none of the seven, counts as green.

## What was not measured

`profile.not_measured` lists every limit the board was not compared with, each with its
`reason`. `profile.complete` is true only when every limit the file gives was compared and
every check measured all it met. It is false for a limit that

- has no row for the board,
- depends on a copper weight the stackup does not give (the 1 oz figure is used),
- belongs to a check that could not measure anything, such as `hole_to_edge` on a board
  without an outline, or
- is not measured by `audit_manufacturing`.

A limit the file leaves out is listed too, and named in `summary`, but leaves `complete`
as it is: the board was measured against all the profile holds. `via_hole_to_hole` is not
listed when the file gives `hole_to_hole`, which then covers vias.

## Files that are refused

A mistake in the file is `malformed_file`, and its reason names the key, as in
`limits.hole_to_edge[1].min_mm: must be a number above 0`. Refused are an unknown key or
limit, a missing key, one given twice, a value of the wrong type, a figure that is not
above 0, a limit without rows, a file without limits, an empty list of colours, a row
after one without conditions, and another `schema_version`. `profile_path` with `profile`
or `fab_house` is refused as well, as the file names its own.
