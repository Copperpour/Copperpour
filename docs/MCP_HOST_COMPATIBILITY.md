# MCP host compatibility

This page records how MCP hosts negotiated protocol revisions `2026-07-28` and
`2025-06-18` against the Copperpour build from
[pull request #1762](https://github.com/Copperpour/Copperpour/pull/1762) (commit
`41e41c0beeed5882a15884c37093697aca9bcb84`; some checks used the earlier commit
`438170a4` of the same pull request, as noted). Measured before #1762 merged; the
change at `41e41c0b` landed on `main` as `0f9e402d` with an identical patch. These
results are from that build, not from a release. Three hosts were tested separately.
Antigravity CLI and Mistral Vibe CLI ran on Fedora Linux 45 against later `main`
commits that include `0f9e402d`: `df3a5b38` (with no subsequent MCP transport or
handler changes) and `52ce4754`, respectively. OpenCode desktop ran on macOS 15.8.5
against the `copperpour 0.21.1` release.

## What to use

- **Claude Code**, **VS Code (Copilot harness)**, and **Antigravity CLI**: either stdio
  or HTTP uses `2026-07-28` with nothing to set.
- **Codex CLI**: stdio uses `2026-07-28` with nothing to set. Over HTTP it stays on
  `2025-06-18` with the short starter listing unless started with
  `--enable mcp_2026_07_28`.
- **Claude Desktop (stdio)**: uses `2025-06-18` and lists every toolset with nothing
  to set.
- **Mistral Vibe CLI 3.2.8**: uses `2025-06-18` on stdio and HTTP. It offers
  `2025-11-25` in `initialize`, does not call `server/discover`, and is rejected
  by modern-only servers. The runs used no MCP protocol flags or opt-ins;
  `vibe config schema` exposed no MCP protocol-negotiation setting.
- **OpenCode 2.6.1 and 2.6.7 (desktop, stdio)**: behavior matches `2025-06-18`
  (inferred; see (d) under Results) with nothing to set. The first listing has 27
  tools and `load_toolset` loads other toolsets on demand. In Code Mode,
  `tools.copperpour.<name>` can reject a newly loaded tool with its own
  `Unknown tool ... Did you mean ...` error until a `search` query returns the
  name; see
  [OpenCode Code Mode rejects a newly loaded tool as unknown](TROUBLESHOOTING.md#opencode-code-mode-rejects-a-newly-loaded-tool-as-unknown).
- **VS Code (Local harness, stdio)** and **Grok Build desktop app (formerly Cursor)**:
  use `2025-06-18`. Over stdio, the full listing was seen with `eager_toolsets = true`
  (see [Configuration](CONFIGURATION.md) and
  [Which clients see a loaded toolset](TROUBLESHOOTING.md#which-clients-see-a-loaded-toolset));
  without it the listing is the short starter one. Over HTTP, Grok Build received a
  listing of 26 and reached `add_schematic_component` through `find_tools`.

A host on `2025-06-18` still works with Copperpour: listing and the read-only call
succeeded in every tested case.

## Results

Environment: macOS 26.7.3 (25G342), arm64, 2026-12-22. One run per case.

| Host | Flags or opt-ins | Transport | Revision | Listed | Call | Modern-only servers |
|---|---|---|---|---|---|---|
| Claude Code 2.1.355 | None | stdio | 2026-07-28 | 337 | OK | Both work |
| Claude Code 2.1.355 | None | HTTP | 2026-07-28 | 336 | OK | Both work |
| Claude Code 2.1.355 | `MCP_PROTOCOL_NEGOTIATION=auto` | stdio | 2026-07-28 | 337 | OK | Both work |
| Claude Code 2.1.355 | `MCP_PROTOCOL_NEGOTIATION=auto` | HTTP | 2026-07-28 | 336 | OK | Both work |
| Claude Desktop 19.39161.7 | None | stdio | 2025-06-18 | 340 (a) | OK | Both fail |
| Codex CLI 0.179.0 | None | stdio | 2026-07-28 | 337 | OK | Both work |
| Codex CLI 0.179.0 | None | HTTP | 2025-06-18 | 26 | OK | Both fail |
| Codex CLI 0.179.0 | `--enable mcp_2026_07_28` | stdio | 2026-07-28 | 337 | OK | Both work |
| Codex CLI 0.179.0 | `--enable mcp_2026_07_28` | HTTP | 2026-07-28 | 336 | OK | Both work |
| VS Code 1.151.1, Copilot harness | None | stdio | 2026-07-28 | 337 (b) | OK | Connected and listed; test tool not called |
| VS Code 1.151.1, Copilot harness | None | HTTP | 2026-07-28 | 336 | OK | Connected and listed; test tool not called |
| VS Code 1.151.1, Local harness | None | stdio | 2025-06-18 | 340 (b) | OK on the second try | Both fail (c) |
| VS Code 1.151.1, Local harness | None | HTTP | Not tested | - | - | Not tested |
| Grok Build 3.35.19 (desktop app, formerly Cursor) | None | stdio | 2025-06-18 | 340 (b) | OK | Both fail |
| Grok Build 3.35.19 (desktop app, formerly Cursor) | None | HTTP | 2025-06-18 | 26 | OK | One works, one fails |

Notes:

- (a) Pure defaults. An existing Copperpour rule gives clients named `claude-ai*` or
  `local-agent-mode-*` every toolset on `2025-06-18`.
- (b) The Copperpour stdio server had `eager_toolsets = true`. That setting has no
  effect on `2026-07-28`. On `2025-06-18` the listing without it is 27 over stdio.
- (c) Observed with commit `438170a4`; the modern-only test servers were the same.

Environment: Fedora Linux 45 (7.3.10-300.fc45.x86_64), x86_64, 2026-12-23. One run per
case, against `copperpour 0.21.1+df3a5b38`.

| Host | Flags or opt-ins | Transport | Revision | Listed | Call | Modern-only servers |
|---|---|---|---|---|---|---|
| Antigravity CLI 1.6.2 | None | stdio | 2026-07-28 | 337 | OK | Both work |
| Antigravity CLI 1.6.2 | None | HTTP | 2026-07-28 | 336 | OK | Both work |

Environment: Fedora Linux 45 (7.3.10-300.fc45.x86_64), x86_64, 2026-12-22. One run per
case, against `copperpour 0.21.1+52ce4754`. The headless CLI ran with
`--trust --auto-approve`, which are not MCP protocol opt-ins.

| Host | Flags or opt-ins | Transport | Revision | Listed | Call | Modern-only servers |
|---|---|---|---|---|---|---|
| Mistral Vibe CLI 3.2.8 | None | stdio | 2025-06-18 | 27 | OK | Both fail |
| Mistral Vibe CLI 3.2.8 | None | HTTP | 2025-06-18 | 26 | OK | Both fail |

Environment: macOS 15.8.5 (24H350), x86_64, 2026-12-22 to 2026-12-24. OpenCode
desktop 2.6.1 and 2.6.7, each over stdio against the `copperpour 0.21.1` release.
No MCP flags or opt-ins were set. Modern-only servers were not run.

| Host | Flags or opt-ins | Transport | Revision | Listed | Call | Modern-only servers |
|---|---|---|---|---|---|---|
| OpenCode 2.6.1 desktop | None | stdio | 2025-06-18 (d) | 27 | OK | Not tested |
| OpenCode 2.6.7 desktop | None | stdio | 2025-06-18 (d) | 27 | OK | Not tested |

Notes:

- (d) Inferred from the 27-tool starter listing and a working `load_toolset`,
  which `2026-07-28` does not offer; no handshake capture or modern-only control
  was run for OpenCode.

## How it was measured

For every host and transport other than OpenCode, we recorded the negotiated
revision, how many entries the host's tool listing had, and one call of the
read-only tool `get_guidance`. To tell real `2026-07-28` support from a successful
fallback to `2025-06-18`, we then pointed the host at two small test servers per
transport that accept only `2026-07-28` and differ in how they refuse an older
client. For OpenCode we recorded only the listing size and the `get_guidance` call;
its revision is inferred (d), and the modern-only servers were not run.

Where asked to locate an editing tool without calling it, these hosts found
`add_schematic_component` and named its four required parameters (`schematic`,
`lib_id`, `x`, `y`): Claude Code, Codex CLI, both VS Code harnesses, Grok Build on
both transports (over HTTP through `find_tools`), Claude Desktop, and Antigravity CLI
on both transports. The lookup was not run for Mistral Vibe CLI or OpenCode. The
Claude Code and Codex CLI lookups ran on commit `438170a4`. No editing tool was
called.

Scripted `2025-06-18` checks against the same server pass on both transports. On
`df3a5b38` and again on `52ce4754`, scripted probes passed for `2025-06-18` (27 stdio,
26 HTTP) and `2026-07-28` (337 stdio, 336 HTTP), with `get_guidance` succeeding in all
four cases. On `52ce4754`, modern discovery advertised both revisions on both
transports. For the Vibe runs, logging proxies recorded the JSON-RPC messages.

## Host details

- **Mistral Vibe CLI 3.2.8**: on Fedora Linux 45, both transports opened with
  `initialize` offering `2025-11-25` and `clientInfo` `mistral-vibe` `3.2.8`.
  Copperpour answered `2025-06-18`; Vibe then listed tools and called
  `get_guidance`. It did not send `server/discover`. Both modern-only controls
  rejected `initialize` with `-32022` and `-32601` on stdio and HTTP.
- **Claude Code**: `MCP_SDK_GENERATION` was unset in every run.
  `MCP_PROTOCOL_NEGOTIATION` was unset in the default runs.
- **Claude Desktop**: opens with `initialize` offering `2025-11-25` and never tries
  `2026-07-28`. The modern-only servers answered with errors `-32022` and `-32601`.
- **VS Code**: has two MCP clients — the Copilot harness (`vscode-agent-host`) and
  the editor's own client, which the Local harness uses and which offers `2025-11-25`.
- **Grok Build (desktop app)**: Cursor was
  [renamed Grok Build on 2026-11-30](https://grok.com/news/cursor-is-now-grok-build).
  The desktop app identifies itself as `cursor-vscode` 1.0.0 and opens with
  `initialize` offering `2025-11-25`. It switched to `2026-07-28` only over HTTP,
  after error `-32022`. It did not switch after `-32020` (HTTP 400), and never on
  stdio. Our reading: this is client behaviour, not a Copperpour fault.
- **Antigravity CLI (`agy`)**: identifies itself as `antigravity-client` `v1.0.0` (HTTP
  `User-Agent: antigravity-client/1.6.2`). It opens directly with `server/discover`
  carrying `2026-07-28` `_meta` and never sends `initialize`. Over HTTP it sends
  matching `MCP-Protocol-Version`, `Mcp-Method`, and `Mcp-Name` headers. It called
  `modern_ping` on all four modern-only test servers (refusing `initialize` with
  `-32022` and `-32601` over stdio, and HTTP 400 `-32022` and `-32020` over HTTP). Over
  HTTP, Copperpour answered `get_guidance` as `text/event-stream` because `agy` sent
  `_meta.progressToken` and accepted SSE, and `agy` handled it cleanly. It also sends
  `notifications/roots/list_changed`, which Copperpour ignores (logging a warning on
  stdio and returning HTTP 202 on HTTP).
- **OpenCode 2.6.1 and 2.6.7 (desktop)**: on macOS 15.8.5 (24H350), x86_64,
  registered as a local stdio server in `opencode.jsonc` under
  `mcp.servers.copperpour` with command `["/usr/local/bin/copperpour", "--stdio"]`.
  The revision is inferred (d): the first listing had 27 tools, `load_toolset`
  worked, and tools it loaded could be called in the same session after Code
  Mode's catalogue refreshed. No HTTP or modern-only run was made. The toolset
  was loaded on the Copperpour server, but Code Mode's own
  `tools.copperpour.<name>` dispatcher refused newly loaded tools with
  `Unknown tool ... Did you mean ...` until a `search` query matched the name. See
  [Troubleshooting](TROUBLESHOOTING.md#opencode-code-mode-rejects-a-newly-loaded-tool-as-unknown).

## Context cost of the full list

On `2026-07-28` the default is the full catalogue. The hosts below defer tool
definitions, so listing every tool costs them far less than the roughly 134,000 tokens
of a client that loads every definition up front. Each figure is the input tokens the
host reported for a one-word reply over stdio.

| Host | No Copperpour | Short list | Full list | Full list adds to short list |
|---|---|---|---|---|
| Claude Code 2.1.355 | Not measured | 17,270 (24 tools) | 23,332 (337 tools) | 6,062 |
| Codex CLI 0.179.0 | Not measured | 14,174 (24 tools) | 14,174 (337 tools) | 0 |
| Antigravity CLI 1.6.4 | 13,644 | 13,777 (24 tools) | 15,748 (347 tools) | 1,971 |

- **Claude Code and Codex CLI**: one run each on macOS arm64, from
  [issue #944](https://github.com/Copperpour/Copperpour/issues/944).
- **Antigravity CLI**: mean of three runs on Fedora Linux 45, 2026-12-29, against
  `copperpour 0.22.0+53e85de6` with the model `gemini-4-neon-low`. Runs of one setup
  differed by at most 14 tokens. The short list is `startup_tools = []`. With the full
  list, the model gave the required parameters of `add_schematic_component` after
  reading its definition, and a `get_guidance` call succeeded.
- **VS Code (Copilot harness)**: not measured.

A host setting or model that turns tool search off brings the full cost back. Shorten
the list with [`startup_tools`](CONFIGURATION.md#startup-tool-list) in that case.

## Not tested

- **Grok Build terminal UI (`grok`)**: not run; no Cursor release from before the
  rename was run either.
- **VS Code (Copilot harness) modern-only calls**: the modern-only servers connected
  and listed, but their test tool was not called; the model reported the tool as
  unavailable although the servers were connected. Cause unknown; the exact model
  used in that harness was not recorded.
- **HTTP on two hosts**: VS Code (Local harness) over HTTP and Claude Desktop over
  HTTP were not tested.
- **Mistral Vibe Desktop and ACP**: not tested, only the Vibe CLI.
- **OpenCode HTTP and modern-only servers**: OpenCode desktop was run only over
  stdio; the modern-only test servers were not run, and revision `2025-06-18`
  is inferred as noted in (d).
- **Platform and sample size**: only macOS (plus Fedora Linux 45 for Antigravity CLI
  and Mistral Vibe CLI) was tested, with one run per case. OpenCode was tested on
  macOS 15.8.5, x86_64, across releases 2.6.1 and 2.6.7.

## Support policy

`2025-06-18` has to stay while Claude Desktop, Grok Build, Codex CLI over HTTP
(default), VS Code's Local harness, Mistral Vibe CLI 3.2.8, and OpenCode desktop
2.6.1/2.6.7 (inferred, see (d)) use it. Our reading: without `2025-06-18`, the
setups tested against the modern-only servers would fail the same way, except
that Grok Build over HTTP worked with one of the two modern-only servers and Codex
CLI over HTTP has the `--enable mcp_2026_07_28` opt-in. OpenCode was not run
against the modern-only servers; its failure is an expectation, not an
observation.
