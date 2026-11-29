### PCB routing and netclass refusals use structured error kinds (minor release)

These refusals now return JSON text with `message` and `error` in the existing MCP
error result. The previous text is available in `message`.

| Tools | Condition | Error kind and fields |
| --- | --- | --- |
| `create_netclass`, `get_netclasses`, `assign_net_to_class`, `delete_netclass` | The sibling `.kicad_pro` is missing | `file_not_found` with `path` and `absolute_path` |
| `assign_net_to_class`, `delete_netclass` | The named class is absent | `stale_target` with `target` and `reason` |
| `delete_netclass` | The exact pattern is absent or the named class does not hold it | `stale_target` with `target` and `reason` |
| `route_pad_to_pad` | A bound live lookup reports no matching footprint or pad | `invalid_argument` with `field` (`ref1`, `pad1`, `ref2`, or `pad2`) and `reason` |
| `route_differential_pair` | The endpoint has no handler for open PCB documents or reports that command as unimplemented | `editor_unavailable` with `editor: "pcb"` and `reason` |

If `assign_net_to_class` encounters an unexpected project or class-list shape, it
retains `handler_error` with its previous text in the JSON `message` and `error.reason`.

These refusals occur before any write. Check the project path for `file_not_found`,
refresh the netclass or pattern selection for `stale_target`, and check the endpoint
named by `field` for `invalid_argument`. For `editor_unavailable`, use a KiCad PCB
editor that serves the board.
