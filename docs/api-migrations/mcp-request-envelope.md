### MCP requests must declare JSON-RPC 2.0 and use scalar IDs (patch release)

MCP requests with a method now require `"jsonrpc": "2.0"` and accept string,
number, or null IDs. Invalid requests receive JSON-RPC error `-32600`.
Clients sending Boolean, object, or array IDs must switch to string or number IDs.
