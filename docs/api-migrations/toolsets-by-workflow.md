### 37 tools move to other toolsets, three of them new (minor release)

Tools of one workflow now share a toolset. Tool names, arguments and behavior are
unchanged, and every existing toolset name stays.

| Tools | Old toolset | New toolset |
|---|---|---|
| `export_specctra_dsn` | `pcb_export` | `autorouting` (new) |
| `route_specctra_dsn`, `check_freerouting` | `integration` | `autorouting` (new) |
| `plan_specctra_ses_import`, `apply_specctra_ses` | `pcb_routing` | `autorouting` (new) |
| `add_zone`, `list_zones`, `delete_zone` | `pcb_board` | `pcb_zones` (new) |
| `add_copper_pour` | `pcb_routing` | `pcb_zones` (new) |
| `refill_zones` | `pcb_export` | `pcb_zones` (new) |
| `plan_zone_stitching`, `plan_edge_stitching` | `pcb_copper` | `pcb_zones` (new) |
| `set_design_rules`, `get_design_rules`, `get_solder_mask_settings`, `set_solder_mask_settings`, `set_predefined_sizes`, `get_predefined_sizes`, `set_layer_constraints`, `set_custom_rule`, `delete_custom_rule`, `list_custom_rules` | `verification` | `pcb_rules` (new) |
| `create_netclass`, `get_netclasses`, `assign_net_to_class`, `delete_netclass` | `pcb_routing` | `pcb_rules` (new) |
| `get_drc_violations` | `pcb_export` | `verification` |
| `check_kicad_ui`, `launch_kicad_ui`, `open_board` | `verification` | `editor_navigation` |
| `copy_routing_pattern` | `verification` | `pcb_routing` |
| `set_board_layer_name` | `verification` | `pcb_board` |
| `add_board_text`, `set_footprint_field` | `pcb_board` | `pcb_text` |
| `get_schematic_layout`, `validate_wire_connections`, `validate_component_connections` | `sch_batch` | `sch_analysis` |

Load the new toolset before calling a moved tool by name. A client that loads only the
old one gets `toolset_not_loaded`, which names the new toolset. `call_tool`,
`auto_load_toolsets` and `eager_toolsets` need no change.

A build with the `freerouting` feature but without `jlcpcb` no longer lists
`integration`, because all of its tools moved to `autorouting`.
