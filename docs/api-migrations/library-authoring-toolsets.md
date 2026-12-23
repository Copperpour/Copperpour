### 19 library tools move to `symbol_editing` and `footprint_editing` (minor release)

Two new toolsets hold the tools that author symbols and footprints. Tool names, arguments
and behavior are unchanged, and every existing toolset name stays.

| Tools | Old toolset | New toolset |
|---|---|---|
| `create_symbol`, `delete_symbol`, `set_symbol_properties`, `edit_symbol_pin` | `library` | `symbol_editing` (new) |
| `rename_symbol`, `edit_symbol_pins`, `delete_symbol_pin`, `add_symbol_pin`, `derive_symbol`, `copy_symbol`, `set_symbol_graphics` | `library_maintenance` | `symbol_editing` (new) |
| `create_footprint`, `edit_footprint_pad`, `set_footprint_graphics`, `set_footprint_metadata`, `set_footprint_models` | `library` | `footprint_editing` (new) |
| `rename_footprint`, `delete_footprint`, `set_footprint_rule_areas` | `library_maintenance` | `footprint_editing` (new) |

`library` keeps search, listing, inspection and registration. `library_maintenance` keeps
`upgrade_library`, `unregister_symbol_library` and `unregister_footprint_library`.

Load the new toolset before calling a moved tool by name. A client that loads only the
old one gets `toolset_not_loaded`, which names the new toolset. `call_tool`,
`auto_load_toolsets` and `eager_toolsets` need no change.
