<a name="top"></a>

<p align="center">
  <img src="docs/assets/copperpour-banner.svg" alt="Copperpour - AI-assisted PCB design for KiCad 10 and 11" width="100%">
</p>

<h1 align="center">Copperpour</h1>

<p align="center">
  AI-assisted PCB design in KiCad 10 and 11, from schematics to manufacturing files.
</p>

<p align="center">
  <a href="https://github.com/Copperpour/Copperpour/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Copperpour/Copperpour/ci.yml?branch=main&amp;style=flat-square&amp;label=CI" alt="CI status on main"></a>
  <a href="https://github.com/Copperpour/Copperpour/releases/latest"><img src="https://img.shields.io/github/v/release/Copperpour/Copperpour?style=flat-square&amp;label=release&amp;color=B87333" alt="Latest release"></a>
  <a href="#requirements"><img src="https://img.shields.io/badge/KiCad-10%20%7C%2011-314CB0?style=flat-square" alt="Requires KiCad 10 or 11"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--only-B87333?style=flat-square" alt="License: AGPL-3.0-only"></a>
</p>

**AI-assisted PCB design for KiCad 10 and 11.** Copperpour is a native KiCad plugin — a
single Rust binary — that lets Claude and other AI assistants design schematics and PCBs
through the [Model Context Protocol](https://modelcontextprotocol.io) (MCP).

**333 tools across 33 on-demand toolsets.** Schematic capture, PCB layout and
routing, ERC/DRC, design-review audits, JLCPCB part search, reference
circuits, and a full manufacturing export pipeline — with bundled skills and agents
that teach Claude KiCad conventions out of the box.

> **Status: beta.** The core toolchain is tested and working, but this is a young
> release and it wants real-world mileage and review. Issues and PRs are welcome —
> see [CONTRIBUTING.md](CONTRIBUTING.md) and the
> [naming conventions](docs/NAMING_CONVENTIONS.md).
>
> **Formerly Konnect.** See [Why Copperpour exists](#why-copperpour-exists).

**New here?** Visit [copperpour.org](https://copperpour.org) for an interactive
install picker, [install](#installation) in four steps below, or follow
[Getting started](docs/GETTING_STARTED.md) through a first board.

## Why Copperpour exists

Copperpour keeps AI-assisted KiCad design open. It is the community-maintained
AGPL-3.0 fork of [Konnect](https://github.com/mixelpixx/Konnect), which went closed
source in October 2026, and Konnect was the successor to
[KiCAD-MCP-Server](https://github.com/mixelpixx/KiCAD-MCP-Server).

- **One binary.** A single self-contained Rust executable, with no Node.js,
  Python or bindings to install.
- **KiCad's IPC API.** Board edits go through KiCad's official IPC API in real
  time, with KiCad's own undo/redo, not the SWIG bindings that KiCad 11 removes.
- **Safe schematic writes.** Its own S-expression engine edits `.kicad_sch` files
  with revision-checked atomic writes.
- **Low context use.** Clients with their own tool search, such as Claude Code, Codex
  CLI and Antigravity CLI, get the full catalogue on MCP `2026-07-28` and load a tool's
  definition only when they need it
  ([measured cost](docs/MCP_HOST_COMPATIBILITY.md#context-cost-of-the-full-list)).
  MCP `2025-06-18` clients start with a ~4,600-token (~18 KB) starter kit and load
  toolsets on demand. For a `2026-07-28` client that loads every definition up front
  (~134,000 tokens, ~534 KB), shorten the list with
  [`startup_tools`](docs/CONFIGURATION.md#startup-tool-list).

## What it does

Instead of describing changes and applying them by hand, the AI works your project
directly:

- **Place and wire schematic components** — add resistors, ICs, connectors; wire them
  together by pin name
- **Lay out the PCB** — place, move, rotate, and route footprints in real time via
  KiCad's IPC API, with full undo/redo integration
- **Run design checks** — ERC, DRC, connectivity validation, decoupling audits,
  power-rail review, BOM health checks
- **Export production files** — Gerbers, drill, BOM, pick-and-place, 3D models, PDF
- **Search JLCPCB parts** — find in-stock components in a local catalog of about
  800k parts and suggest alternatives
- **Start from reference circuits** — USB-C, LDO, buck converter, STM32, I2C, LED
  templates with verified component values
- **Watch it happen** — a live viewer of the schematic and the board auto-refreshes on
  every save

The full tool catalog is documented in [tool-directory.md](tool-directory.md).
Copperpour can also send scrubbed bug and feature reports to Sentry with your approval (automatic sending is off by default); see [Issue reporting and privacy](docs/CONFIGURATION.md#issue-reporting-and-privacy).
It never looks for updates by itself. To check, select **Check for updates** in
Copperpour Settings or run `copperpour status --check-update`; see
[Update check](docs/CONFIGURATION.md#update-check).

## How it works

| Layer | Mechanism |
|-------|-----------|
| Schematic editing | Direct `.kicad_sch` S-expression editing with atomic writes (no KiCad required) |
| PCB editing | KiCad IPC API (NNG + protobuf) — real-time and undo-aware; single-footprint placement has a safe headless fallback |
| Specctra routing | Revision-bound Rust DSN export, local Freerouting MCP routing, and strict one-transaction SES import; native export via KiCad 11 IPC or the authenticated KiCad 10 bridge is opt-in |
| Exports & checks | `kicad-cli` subprocess (Gerber, PDF, ERC, DRC, …) |
| Transport | MCP JSON-RPC over stdio (default), or Streamable HTTP (`transport = "http"` / `"both"`) |

Explore the request path and safety boundaries in the
[interactive architecture diagrams](docs/ARCHITECTURE_DIAGRAMS.md).

## Installation

Requires **KiCad 10 or 11** on Windows, macOS or Linux. See
[Requirements](#requirements) for the state of KiCad 11 support.

### Choose your install method

Pick **one** path so you don't install two separate Copperpour binaries by accident:

| Your setup | Recommended install | Then connect your AI client |
| --- | --- | --- |
| **Claude Desktop** | Download the OS `.mcpb` extension bundle | Install in Claude Desktop (Step 2 not needed) |
| **KiCad-first / GUI users** (Claude Code, Codex, Cursor, Antigravity, others) | Install **Copperpour** from KiCad's **Plugin and Content Manager** | Open **Copperpour Settings** from PCB Editor → **AI clients** → **Connect a client** |
| **Terminal / AI-CLI users** (Claude Code, Codex, Cursor, Antigravity, Gemini CLI) | `brew install copperpour/tap/copperpour` (macOS/Linux), `cargo-binstall`, or the KiCad PCM plugin | Run `copperpour settings` (on `PATH`) or open **Copperpour Settings** in PCB Editor (PCM) → **AI clients** → **Connect a client** (manual snippet for Gemini CLI) |

**What the KiCad PCM plugin adds** over a `.mcpb` or standalone binary install:
the **Copperpour Settings** toolbar button in PCB Editor and, on KiCad 10, the opt-in
[native Specctra export bridge](docs/KICAD_INTEGRATION.md). Every MCP tool and the
embedded schematic viewer live inside the single Copperpour binary.

<a id="step-1-install-the-plugin-into-kicad"></a>
### Step 1: Install Copperpour

<a id="setup-with-claude-desktop"></a>
- **Claude Desktop (`.mcpb` extension — recommended):** download the `.mcpb`
  bundle for your OS from
  [Releases](https://github.com/Copperpour/Copperpour/releases)
  (`copperpour-v<version>-windows-x86_64.mcpb`,
  `copperpour-v<version>-macos-universal.mcpb`,
  `copperpour-v<version>-linux-x86_64.mcpb`, or
  `copperpour-v<version>-linux-aarch64.mcpb`), then install it via
  **Settings → Extensions → Advanced settings → Install Extension…** (or
  double-click on Windows/macOS). The `.mcpb` bundle is self-contained — you do
  not need the KiCad PCM plugin unless you also want the toolbar button or,
  on KiCad 10, the opt-in native Specctra export bridge. Operating guidance is served via
  MCP instructions/resources and `get_guidance` (Claude Desktop skill ZIP uploads
  remain separate). See the
  [Claude Desktop extension guide](docs/CLAUDE_DESKTOP_EXTENSION.md) for upgrade,
  uninstall, and Linux notes.
- **KiCad PCM plugin (KiCad-first / GUI users):** in KiCad, open **Plugin and
  Content Manager**, find **Copperpour** on the **Plugins** tab, choose
  **Install**, then **Apply Pending Changes**, and restart KiCad. For a release
  that isn't listed there yet, download the PCM zip for your OS from
  [Releases](https://github.com/Copperpour/Copperpour/releases) and choose
  **Install from File** instead: `copperpour-pcm-v<version>-windows.zip`,
  `copperpour-pcm-v<version>-macos.zip`, or `copperpour-pcm-v<version>-linux.zip`
  (Linux bundles both `x86_64` and `aarch64`; macOS is universal for Apple
  Silicon and Intel). KiCad PCM shows per-OS encoded versions (`patch * 10 + os`:
  `1` = Linux, `2` = macOS, `3` = Windows, e.g. `0.22.1`/`0.22.2`/`0.22.3` for
  `0.22.0`).
- **Terminal / CLI binary (optional alternative to PCM):** install with
  `brew install copperpour/tap/copperpour` (macOS/Linux) or
  `cargo binstall --git https://github.com/Copperpour/Copperpour copperpour`, or
  unpack a standalone archive under
  [Advanced installation](#advanced-installation).

**Turn on the KiCad API (all users):** in KiCad, enable
**Preferences → Plugins → Enable KiCad API**. Most PCB tools need KiCad running
with the board open; schematic editing, exports, ERC, and DRC work headless.

In PCB Editor, find **Copperpour Settings** on the toolbar. With Debian's system
Python, install `python3-venv` (`sudo apt install python3-venv`) so KiCad can
create the virtual environment for this toolbar action. See
[settings troubleshooting](docs/TROUBLESHOOTING.md#plugin-doesnt-appear-in-kicad)
if setup already failed.

<a id="macos"></a>
Copperpour finds KiCad executables on `PATH` and in standard install locations,
including the macOS app bundle. Normal installations need no manual path settings.

### Step 2: Register the MCP server

Claude Desktop `.mcpb` users can skip straight to [Step 4](#step-4-verify).

For all other supported clients, open **Copperpour Settings** from KiCad's PCB Editor
toolbar or run `copperpour settings` if Copperpour is on `PATH`. Under **AI clients**,
select **Connect a client**, pick your client, and select **Connect**, then restart
the client to load Copperpour. Save any changes in that client's settings before you
connect so it does not overwrite the change.

| Client | Platforms | User-level MCP profile |
| --- | --- | --- |
| [Codex](https://learn.chatgpt.com/docs/extend/mcp) | Linux, macOS, Windows | `~/.codex/config.toml`, or `config.toml` in `CODEX_HOME` |
| [Claude Code](https://code.claude.com/docs/en/mcp#user-scope) | Linux, macOS, Windows | `~/.claude.json`, or `.claude.json` in `CLAUDE_CONFIG_DIR` |
| [Claude Desktop](docs/CLAUDE_DESKTOP_EXTENSION.md) | Linux, macOS, Windows | `claude_desktop_config.json` in the [Claude Desktop folder](#claude-desktop-manual-fallback); the `.mcpb` extension is recommended |
| [Cursor](https://cursor.com/docs/mcp) | Linux, macOS, Windows | `~/.cursor/mcp.json` |
| [Antigravity](https://antigravity.google/docs/mcp) | Linux, macOS, Windows | `~/.gemini/config/mcp_config.json` |

Settings connects this copy of Copperpour using its full path, checks user-level
settings files only, and will not add a second entry when Claude Desktop already has
the Copperpour `.mcpb` extension. If a client already starts another copy of Copperpour,
such as an older PCM install, Settings shows that entry, and **Reconnect** replaces it.
If the `.mcpb` extension is enabled too, Settings names the settings file and offers only
**Disconnect**. **Disconnect** removes only Copperpour's entries from that file.

For **Gemini CLI** or other MCP clients not listed above, expand the manual
instructions below.

<details>
<summary><b>Manual registration and conflict resolution</b>: PCM binary paths, CLI commands, and JSON snippets</summary>

To get a ready-to-paste entry with this copy's path already filled in, open the client
in Copperpour Settings and expand **Manual setup**, or run `mcp-config`:

```bash
copperpour mcp-config --client cursor
```

PCM installs do not put Copperpour on `PATH`, so run it by its full path from the table
below. Supported `--client` values are `codex`, `claude`, `claude_desktop`, `cursor`,
and `antigravity` (alias `agy`). Without `--client`, the command prints an entry for
every supported client. It changes no files.

**PCM server binary paths**

| OS | Server binary |
| --- | --- |
| Windows | `C:\Users\<YOU>\Documents\KiCad\10.0\3rdparty\plugins\com_github_copperpour_copperpour\bin\copperpour.exe` |
| macOS | `~/Documents/KiCad/10.0/3rdparty/plugins/com_github_copperpour_copperpour/bin/copperpour` |
| Linux | `~/.local/share/kicad/10.0/3rdparty/plugins/com_github_copperpour_copperpour/bin/copperpour` |

These are the KiCad 10 paths. On KiCad 11 the version folder is `11.0`.

In the dual-arch Linux package, `bin/copperpour` is a small `sh` launcher that
runs the `x86_64` or `aarch64` server beside it, so the path is identical on
both architectures. macOS places its universal binary directly at
`bin/copperpour`.

<a id="claude-desktop-manual-fallback"></a>
**Claude Desktop (manual fallback)**: if you prefer manual registration or your
Linux Claude Desktop build does not support `.mcpb` installs, add the entry below to
`claude_desktop_config.json` (`%APPDATA%\Claude\` on Windows,
`~/Library/Application Support/Claude/` on macOS, `~/.config/Claude/` on Linux)
and restart Claude Desktop. The packaged (MSIX) Windows app uses
`%LOCALAPPDATA%\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude\`
instead, when that folder exists.

```json
{
  "mcpServers": {
    "copperpour": {
      "command": "C:\\Users\\<YOU>\\Documents\\KiCad\\10.0\\3rdparty\\plugins\\com_github_copperpour_copperpour\\bin\\copperpour.exe",
      "args": ["--stdio"]
    }
  }
}
```

**Claude Code (user profile)**

To resolve a conflict reported by Settings, inspect the existing user entry in
`~/.claude.json` or the displayed MCP profile. Review the transport, command, and
arguments against the setup below. A stdio entry uses the executable path shown
in Settings and the server arguments after it. To replace an entry you no longer
need, remove that exact user-scoped entry and add it again.

```bash
claude mcp remove copperpour --scope user
claude mcp add --transport stdio --scope user copperpour -- "/path/to/copperpour" --client claude --stdio
```

If the existing entry uses another name, use that name when removing or editing
it. For a first-time registration, use just the add command. Restart Claude
Code and refresh Settings to confirm the user entry.

For project-level setup, use the JSON snippet in your project root's
`.mcp.json` (see [examples/](examples/)).

**Codex**

When Settings reports a conflict, inspect the displayed `config.toml` or run
`codex mcp get copperpour`. Check the command, arguments, and enabled state in
the existing `mcp_servers` entry. If you intend to replace it, run
`codex mcp remove copperpour` first. Use the existing entry's name if it
differs. Then add the stdio entry using the executable shown in Settings.

```bash
codex mcp add copperpour -- "/path/to/copperpour" --client codex --stdio
```

To make toolsets loaded during a Codex session available for direct calls, enable
[MCP tool-list refresh](docs/TROUBLESHOOTING.md#codex-keeps-the-initial-tool-list).

**Cursor**

If Settings shows **Needs attention** for Cursor, open it to see why. For a conflicting
entry in `~/.cursor/mcp.json`, Settings shows the current entry and **Reconnect**
replaces it.

**Antigravity**

When Settings reports a conflict, inspect `~/.gemini/config/mcp_config.json` or
run `agy mcp list`. Check the command, arguments, `disabled` state, and transport
in the existing `mcpServers` entry. If you intend to replace it, run
`agy mcp remove copperpour` first, then add the stdio entry using the executable
shown in Settings:

```bash
agy mcp add copperpour -- "/path/to/copperpour" --stdio
```

**Gemini CLI**: add a `copperpour` entry to `~/.gemini/settings.json` (or run
`gemini mcp add --scope user copperpour "/path/to/copperpour" -- --stdio`):

```json
{
  "mcpServers": {
    "copperpour": {
      "command": "/path/to/copperpour",
      "args": ["--stdio"]
    }
  }
}
```

**Other MCP clients**: register a stdio server with the binary as the command and
no arguments. Most clients take the same shape as Claude Desktop:

```json
{
  "mcpServers": {
    "copperpour": { "command": "/path/to/copperpour" }
  }
}
```

</details>

### Step 3: Install the skills (optional)

MCP registration is enough to receive short operating rules each session.
The server also serves its bundled skills and references on demand through
`get_guidance` and MCP resources, matching the running binary. No local skill
installation is needed for this guidance. Client support determines whether it
uses the instructions/resources; `get_guidance` is available before toolset loading.

Clients that support the MCP skills extension over `2026-07-28` list the bundled skills
by themselves without `init`. Claude Code 2.1.331 and later (in interactive use; off by
default on Team and Enterprise plans until 21 January 2027) and OpenCode 2.6.0 and later
support it.

If you also ran `copperpour init`, such a client shows each skill twice. Run
`copperpour uninstall` with the same options as `init`, and the same
`COPPERPOUR_SKILLS_DIR` if you had set it, to keep only the server's copies. In default
Claude Code and Codex folders, it deletes local edits (back them up first) and removes
Claude Code agents and hooks `init` installed. With `--skills-dir` or Gemini, Cursor,
and Antigravity presets, it leaves agents and hooks alone and keeps edited files, which
show up as duplicates until you move them. Keep the installed files if you want to edit
the skills or use those agents and hooks.

If you already installed skills for Claude Code, Codex, Cursor, or Antigravity in their
default folders, Copperpour Settings checks them against this version. Open the client
in Settings and select **Update skills** to refresh unedited files and hooks. Files you
edited or added yourself are kept so you can compare them by hand. Start a new session
in the client after updating. Updating skills is separate from connecting the client.

Run `init` only if you want native skill discovery, locally editable skill files,
or Claude agents/hooks. Use the binary from Step 2 (PCM does not add it to `PATH`)
and choose the client where you want to use the skills:

| Client | Install command or workflow | Default skills location |
| --- | --- | --- |
| [Claude Code](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview) | `copperpour init --client claude` (default) | `~/.claude/skills` |
| [Codex CLI / desktop](https://learn.chatgpt.com/docs/build-skills) | `copperpour init --client codex` | `~/.agents/skills` |
| [Gemini CLI](https://geminicli.com/docs/cli/skills/) | `copperpour init --client gemini` | `~/.gemini/skills` |
| [Cursor](https://cursor.com/docs/skills) | `copperpour init --client cursor` | `~/.cursor/skills` |
| [Antigravity](https://antigravity.google/docs/skills) | `copperpour init --client antigravity` (alias `agy`) | `~/.gemini/config/skills` |
| [Claude Desktop chat](https://support.claude.com/en/articles/12512180-use-skills-in-claude) | Manual skill ZIP upload; no `init` preset | Managed in Claude |

With no client or directory override, `copperpour init` selects Claude Code,
including its agents and hooks. Codex installs skills only and also covers the
desktop app. Gemini, Cursor, and Antigravity use the ownership-checked, skills-only installer. Claude Desktop
skill ZIP packaging is outside this installer.

Use the same `--client` with `status` and `uninstall`, for example
`copperpour status --client cursor`. For custom or project skills directories,
see [Managing skills](#advanced-installation), including update/removal behavior.
An explicit `--skills-dir` overrides everything. `COPPERPOUR_SKILLS_DIR` applies
only when neither `--skills-dir` nor `--client` is given. Either override selects
skills-only mode.

Skill installation is separate from registering the MCP connection in Step 2.
It does not deploy skills or Copperpour to remote/cloud agent environments.
Gemini CLI and Cursor also discover the shared `~/.agents/skills` directory: if you
already installed there with `--client codex`, use that target rather than
installing duplicate copies.

### Step 4: Verify

Ask your AI client for something read-only on an existing project:

> Show the project info for `~/kicad/myboard/myboard.kicad_pro`.

It should answer from `get_project_info` with the project name, its schematic and
PCB paths, and the KiCad version that wrote them. If Copperpour's tools don't show
up, or the call fails, ask for `get_installation_info`: it reports which binary is
serving, and whether it found `kicad-cli` and the KiCad API. See also
[Troubleshooting](#troubleshooting).

> [!TIP]
> **Installed? Continue with [Getting started →](docs/GETTING_STARTED.md)**
>
> It walks you from an empty project through schematic, PCB layout, design review and
> manufacturing files, with example prompts for each step.

## Advanced installation

You don't need any of this for a normal install. Expand a section when you need it.
For unusual KiCad locations or a custom API socket, see
[Manual configuration](docs/CONFIGURATION.md).

<details>
<summary><b>Install with Homebrew</b>: prebuilt binary on <code>PATH</code></summary>

```bash
brew install copperpour/tap/copperpour
```

This installs the standalone `copperpour` MCP server from the
[Copperpour/homebrew-tap](https://github.com/Copperpour/homebrew-tap) tap using the
published `x86_64` or `aarch64` release tarball for macOS or Linux. Register the
installed binary as in Step 2 (it lives at `$(brew --prefix)/bin/copperpour`).

</details>

<details>
<summary><b>Standalone binary</b>: run the server without the KiCad plugin</summary>

The Releases page also has standalone server archives (`copperpour-v<version>-<target>`,
for example `aarch64-apple-darwin` or `aarch64-unknown-linux-gnu`). Unpack one and
register the binary as in Step 2.

On macOS these files are not code-signed yet. If you downloaded one through a
browser, clear the quarantine flag first:

```bash
tar xzf copperpour-v*-aarch64-apple-darwin.tar.gz
xattr -d com.apple.quarantine ./copperpour
./copperpour --help
```

</details>

<details>
<summary><b>Install with <code>cargo-binstall</code></b>: prebuilt binary on <code>PATH</code></summary>

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), you can install a
prebuilt release binary for Linux (`x86_64`, `aarch64`), macOS (`x86_64`, `aarch64`), or
Windows (`x86_64`) without `protoc`, `cmake`, or compiling from source:

```bash
cargo binstall --git https://github.com/Copperpour/Copperpour copperpour
```

Register the installed binary as in Step 2. On macOS, release archives are not
code-signed yet; see the quarantine note under Standalone binary if macOS blocks launch.

</details>

<details>
<summary><b>Build from source</b>: Rust, <code>protoc</code> and <code>cmake</code></summary>

You need [Rust](https://rustup.rs), `protoc` and `cmake`:

| System | Install the build tools |
| --- | --- |
| Windows | `choco install protoc cmake` |
| macOS | `brew install protobuf cmake` |
| Debian, Ubuntu | `apt install protobuf-compiler libprotobuf-dev cmake` |
| Fedora | `dnf install protobuf-compiler protobuf-devel cmake` |

Then build:

```bash
cargo build --release -p copperpour
```

The program is at `target/release/copperpour`, including the browser schematic
viewer. See [DEV.md](DEV.md) for build and test details.

For a build that makes no outbound connections, leave out the integrations:

```bash
cargo build --release -p copperpour --no-default-features
```

[DEV.md](DEV.md#build-features) lists what that build leaves out.

</details>

<details>
<summary><b>Managing skills</b>: check, update or remove what <code>copperpour init</code> installed</summary>

Use the same client or directory selection for all three commands:

- `copperpour status` compares installed guidance with the running binary's bundle.
- Re-run `copperpour init` after upgrading to update the installed files.
- `copperpour uninstall` removes the installed guidance.

For example, add `--client cursor` to each command for Cursor. Without a client or
directory override, these commands select Claude Code. Native Claude Code and
Codex installs overwrite differing files on update and remove their named assets
on uninstall, so back up local changes first. The Gemini, Cursor, and Antigravity
presets and all custom directory targets use the ownership checks described below.
MCP startup checks native Claude Code/Codex installs and reports drift in its
initialize notice and `get_installation_info`. Use explicit `status` with the
same target/preset for portable installations.

For project-scoped guidance or another isolated target, choose an absolute skills
root:

```sh
copperpour init --skills-dir /absolute/path/to/client/skills
copperpour status --skills-dir /absolute/path/to/client/skills
copperpour uninstall --skills-dir /absolute/path/to/client/skills
```

On Windows, use an absolute path such as `"C:\agent\skills"`. Alternatively set
`COPPERPOUR_SKILLS_DIR`. The variable applies only when neither `--skills-dir` nor
`--client` is given, and the commands name it when it selects the target. Empty or
relative targets are rejected. These three commands use the custom target in
**skills-only** mode, even with `--client claude --skills-dir <path>`: they do not write client profile
files, agents, hooks, or native installation markers. Without an override, the
client defaults in Step 3 apply. The override does not configure MCP startup or
the double-click installer.

Point your client's skill discovery at this root. It contains portable Markdown
`<skill>/SKILL.md` files with frontmatter and optional `references/` files; automatic
discovery depends on the client. Clients without skill discovery can read those
files as guidance. Claude agents and hooks are separate integrations.

The portable installer (custom targets and Gemini/Cursor/Antigravity presets)
records the installed contents in `.copperpour-skills.json` inside the target.
Keep that ownership marker: uninstall removes only recorded files whose contents
still match, preserves edits and unrelated files, and removes
only empty skill directories. It never removes the root. Reinitializing refuses
to overwrite locally edited or unowned content that differs from the bundle;
back it up and move it aside before updating. The portable installer rejects
symlinks at the root or along managed paths, including the ownership marker. Avoid concurrent
installers or edits while installing/removing skills.

</details>

<details>
<summary><b>Autorouting</b>: route boards with Freerouting</summary>

Copperpour can autoroute a board with [Freerouting](https://freerouting.org):
`check_freerouting` checks the setup, then `export_specctra_dsn` →
`route_specctra_dsn` → `plan_specctra_ses_import` → `apply_specctra_ses` exports
the board, routes it, and imports the result.

A board routed by a script or another program needs no session file:
`plan_routed_board_import` compares that `.kicad_pcb` with the open board, checks its new
tracks and vias with KiCad's DRC, and `apply_copper` adds them in one undo step.

Fixed straight tracks and through vias are preserved. Netted copper zones export
as planes, and [supported rule areas](docs/api-migrations/archive/v0.17.0.md#the-specctra-round-trip-keeps-rule-areas-as-keep-outs-minor-release)
export as keep-outs with whole-micrometre vertices. Routed arcs, unlocked routing
and unsupported zone/rule-area forms are refused before export.

Optionally, KiCad can export the board itself instead of Copperpour's Rust writer by
setting `native_bridge_mode` to `"prefer"` (fall back to the Rust writer) or
`"require"` (fail if native export fails or is invalid). On KiCad 11, PCB Editor runs
its own exporter over IPC with no plugin or setting; on KiCad 10, turn on **Allow KiCad
10 to export boards for Freerouting** in Copperpour Settings and restart KiCad first.
Native export is attempted before Rust-only outline checks; shared import-safety limits
still apply.
See [the mode contract](docs/KICAD_INTEGRATION.md).

</details>

## Schematic viewer

The `open_schematic_viewer` MCP tool starts a browser viewer that refreshes when
saved schematic files change. Pass the root sheet of a hierarchy to get a sheet
selector. The tool returns a private loopback URL and asks the OS to open it;
use `open_browser: false` to return the URL without opening a browser. If opening
a browser fails, the service remains available at the returned URL.

When the project has a board, a **PCB** tab shows it beside the schematic, and a saved
board refreshes it. Copper, silkscreen and mask can be shown or hidden as groups or layer
by layer, and Edge.Cuts on its own; the masks start hidden. The board is the
`.kicad_pcb` beside the root schematic with its name; pass `board` for another one.

The server reuses one viewer per canonical root schematic and board for the MCP server
context. Keep the URL private: its fragment contains the launch credential.
Stdio disconnect or HTTP server shutdown ends the viewer; disconnecting a client
from the stateless HTTP transport does not stop it. The display reflects saved
files, including agent edits, rather than unsaved KiCad changes. Pan by dragging,
zoom with the wheel, press `0` to fit or `R` to refresh, and use the toolbar to
select sheets or launch KiCad. Browser mode is bound to its root at launch and
has no file-drop control. It needs `kicad-cli`, using the server's configured path
or normal discovery, and a browser; no Tauri runtime is needed.

The browser viewer is embedded in the MCP server and PCM package. No separate
viewer executable or GTK/WebKit/WebView build is needed. The standalone
`schematic-viewer` command has been retired; use `open_schematic_viewer` instead.
See the [retirement migration](docs/api-migrations/archive/v0.17.0.md#standalone-tauri-schematic-viewer-retired-minor-release) and
[browser response contract](docs/api-migrations/archive/v0.17.0.md#open_schematic_viewer-uses-the-browser-service-standalone-tauri-viewer-deprecated-minor-release).

## Requirements

- KiCad 10 or 11 on Windows, macOS or Linux. On KiCad 10, Windows is the most tested;
  macOS and Linux have had less hands-on testing.
- For KiCad 11, Copperpour 0.22.0 or newer. KiCad 11.0.0 is not released yet: support is
  tested against `11.0.0-rc1` on Linux. See
  [what differs between the versions](docs/KICAD_INTEGRATION.md#supported-kicad-versions).
- `kicad-cli`, which ships with KiCad, for exports, ERC and DRC.
- For most PCB tools, KiCad running with the board open and its API enabled. A few
  placement tools [fall back to the closed board file](docs/TROUBLESHOOTING.md#pcb-tools-return-kicad-must-be-running-with-the-board-loaded).

## License

Copperpour is licensed under the **[GNU AGPL-3.0](LICENSE)**.

If you're a hobbyist, student, freelancer, or open-source project: **use it freely,
no strings attached.** Design boards, ship them, sell them.

If you're a business: using it in-house is free too. The AGPL's conditions apply when
you distribute Copperpour, or let outside users interact with a modified copy over a
network. Then they get its source under the same license.

## Troubleshooting

Start with `get_installation_info`: it reports which binary is serving, and whether it
found `kicad-cli` and the KiCad API. The common problems:

- [Plugin doesn't appear in KiCad](docs/TROUBLESHOOTING.md#plugin-doesnt-appear-in-kicad)
- [PCB tools return "KiCAD must be running with the board loaded"](docs/TROUBLESHOOTING.md#pcb-tools-return-kicad-must-be-running-with-the-board-loaded)
- [A schematic write is blocked by a KiCad editor lock](docs/TROUBLESHOOTING.md#a-schematic-write-is-blocked-by-a-kicad-editor-lock)
- ["kicad-cli not found"](docs/TROUBLESHOOTING.md#kicad-cli-not-found)
- [Tools don't appear after `load_toolset`](docs/TROUBLESHOOTING.md#tools-dont-appear-after-load_toolset)

[docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) covers the rest, including socket
setup and transaction recovery.

## Support

- Website: [copperpour.org](https://copperpour.org)
- Issues & feature requests: [GitHub Issues](https://github.com/Copperpour/Copperpour/issues)
- Contributing: [CONTRIBUTING.md](CONTRIBUTING.md)
