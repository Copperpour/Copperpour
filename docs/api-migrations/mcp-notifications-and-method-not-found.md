### MCP JSON-RPC notifications receive no response and unknown requests return `-32601` (patch release)

Incoming JSON-RPC messages without an `id` member (notifications such as
`notifications/roots/list_changed` and `notifications/cancelled`) no longer receive an
`id: null` error response. Over stdio, no frame is emitted on stdout; over Streamable
HTTP, `POST /mcp` responds with `202 Accepted` and an empty body.

Requests that carry an `id` for an unknown JSON-RPC method now return JSON-RPC error code
`-32601` (Method not found) instead of `-32603` (Internal error). Callers that previously
matched `-32603` for unknown MCP methods should check `-32601`.
