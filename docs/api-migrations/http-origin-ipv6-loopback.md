### Streamable HTTP `Origin` check accepts IPv6 loopback ports (patch release)

Issue #2094. The Streamable HTTP transport (`POST /mcp`, `GET /mcp`, `GET /mcp/sse`, and
`GET /health`) now parses the `Origin` header as a URI authority instead of splitting on
`:`.

IPv6 loopback origins with a port (such as `http://[::1]:8080` and
`https://[::1]:8443`) are now accepted instead of returning `403 Forbidden`. Scheme and
`localhost` matching is ASCII case-insensitive (e.g. `HTTP://LOCALHOST:3000` and
`HTTP://[::1]:8080`). `localhost` and `127.0.0.1` remain accepted with or without a valid
`u16` port over `http` or `https`, and requests without an `Origin` header still pass
through.

Malformed or spoofed `Origin` values that previously bypassed the `:` split—including
userinfo (`http://localhost:80@evil.com`), port-bearing paths, queries, or fragments
(such as `http://localhost:3000/path`), empty, signed (`+8080`), or out-of-range ports
on `localhost`/`127.0.0.1`, non-ASCII header bytes, and repeated `Origin` headers—now
return `403 Forbidden`. IPv6 host suffixes such as `http://[::1].evil.com:8080` remain
rejected with `403 Forbidden`. Send a single `scheme://host[:port]` loopback `Origin`
header (or omit `Origin` for non-browser clients).
