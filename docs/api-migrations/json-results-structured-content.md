### JSON tool results are also served as `structuredContent` (minor release)

Issue #2097. When a `tools/call` result is one JSON object, refusals included, the
response now carries the same object as MCP `structuredContent`, over both `2025-06-18`
and `2026-07-28`. The `content` text block and `isError` are unchanged, so a client that
parses the text needs no change. Such a response is about twice as large.

`structuredContent` is absent when the text is not a JSON object, and when the result has
more than one content block, such as the JSON and PNG of `render_schematic_png` with
`inline: true`. Some clients give their model `structuredContent` in place of `content`,
and would lose the image. Keep reading `content` for those results.
