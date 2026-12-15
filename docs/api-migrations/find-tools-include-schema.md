### `find_tools` returns input schemas with `include_schema` (minor release)

`find_tools` accepts an optional `include_schema` boolean (default `false`).
When it is `true`, each match also carries `input_schema`: the tool's input
schema as `tools/list` advertises it, for every match whether or not its
toolset is loaded. A client that cannot refresh `tools/list` can then learn a
tool's arguments before running it through `call_tool`. A search without the
argument returns the same matches as before.
