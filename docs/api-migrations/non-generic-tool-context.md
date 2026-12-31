### `copperpour-core` contexts hold the shared router (minor release)

This affects only Rust code that links `copperpour-core`. MCP tools, their arguments and
their responses are unchanged.

`ToolContext`, `ToolDef` and `ToolHandlerFn` no longer have a router type parameter
(issue #2142). `ToolContext::new` and `new_with_observer` still take an
`Arc<copperpour_core::router::ToolRouter>`. Two things differ on the context:

- `ToolContext::router` is the shared router, a different type from
  `copperpour_core::router::ToolRouter`. It has no `check_startup_tools`, and its
  `all_toolsets()` entries have no `tool_count()`. Keep your own `Arc<ToolRouter>` for
  the first (it shares its loaded toolsets with the context), and use
  `router::registry::tool_count` for the second.
- `ToolContext::issue_reporter` and `set_issue_reporter` need
  `issue_reporting::ContextIssueReporter` in scope. The methods of the same name on
  `McpHandler` are unchanged.
