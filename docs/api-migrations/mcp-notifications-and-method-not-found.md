### MCP JSON-RPC notifications receive no response and unknown requests return `-32601` (patch release)

Incoming JSON-RPC messages without an `id` member (notifications such as
`notifications/roots/list_changed`, `notifications/cancelled`, or malformed messages
without `id`) no longer receive an `id: null` error response. Over stdio, no frame is
emitted on stdout; over Streamable HTTP, `POST /mcp` responds with `202 Accepted` and an
empty body.

Request-only MCP methods such as `tools/call` and `initialize` sent without an `id` are
ignored without executing the tool or mutating server state. Malformed requests that carry
a string, number, or null `id` still return `-32600` (Invalid Request) and echo that `id`;
non-spec `id` types (such as objects or arrays) return `id: null`.

Requests that carry an `id` for an unknown JSON-RPC method (including
`notifications/initialized` sent with an `id`) now return JSON-RPC error code `-32601`
(Method not found) instead of `-32603` (Internal error) or no response. Callers that
previously matched `-32603` for unknown MCP methods should check `-32601`.
