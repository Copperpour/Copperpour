### `set_visual_baseline` and `compare_visual_baseline` report renderer `resvg-0.51.0` (minor release)

The `resvg` and `usvg` dependency bump from 0.48.1 to 0.51.0 changes the
`RENDERER_ID` constant from `"resvg-0.48.1"` to `"resvg-0.51.0"`. This constant
is exposed to callers through two MCP tools:

- `set_visual_baseline` returns `"renderer": "resvg-0.51.0"` in its response
  and stores it in the baseline metadata file.
- `compare_visual_baseline` compares the stored baseline's `renderer` field
  against the current `RENDERER_ID`. Baselines set before this change (with
  `"resvg-0.48.1"`) now produce a `baseline_stale_renderer` warning:
  `baseline was rendered by resvg-0.48.1 but this binary renders with
  resvg-0.51.0 — pixel drift may be renderer drift; re-set the baseline to
  clear`.

Callers who rely on the renderer identity in responses or who have stored
baselines should expect the new renderer ID string and the stale-renderer
warning until they re-set their baselines with `set_visual_baseline`.
