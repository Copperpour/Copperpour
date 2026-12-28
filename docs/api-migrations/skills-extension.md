### The bundled skills are listed through the MCP skills extension (minor release)

Issue #2039. On MCP `2026-07-28`, `server/discover` declares
`io.modelcontextprotocol/skills` in `capabilities.extensions` with no optional features.
`skills/list` returns the six bundled skills with their `frontmatter` and resource
digests and sizes, and `skills/get` returns one entry by its `SKILL.md` `uri`; file
contents stay on `resources/read`.

Clients with the extension list the skills without `copperpour init`. If you also ran
`init`, they show both sets; run `copperpour uninstall` with the same options as `init`,
and the same `COPPERPOUR_SKILLS_DIR` if you had set it, to keep only the server's
copies. In default Claude Code and Codex folders, `uninstall` deletes local edits (back
them up first) and removes Claude Code agents and hooks `init` installed. With
`--skills-dir` or Gemini, Cursor, and Antigravity presets, it leaves agents and hooks
alone and keeps edited files, which show up as duplicates until you move them.
`2025-06-18`, `get_guidance`, resources, `init`, and tool names and counts are
unchanged.
