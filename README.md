# symgraph

[![CI](https://github.com/grahambrooks/symgraph/actions/workflows/ci.yml/badge.svg)](https://github.com/grahambrooks/symgraph/actions/workflows/ci.yml)
[![Release](https://github.com/grahambrooks/symgraph/actions/workflows/release.yml/badge.svg)](https://github.com/grahambrooks/symgraph/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![Rust](https://img.shields.io/badge/rust-1.90%2B-blue.svg)](https://www.rust-lang.org)
[![MCP](https://img.shields.io/badge/MCP-compatible-green.svg)](https://modelcontextprotocol.io)

Semantic code intelligence MCP server - build knowledge graphs of codebases to enhance AI-assisted code exploration.

symgraph is a rust implementation of https://github.com/colbymchenry/codegraph. Why? Ongoing exploration of compiled
binary deployment of MCP Servers.

## Features

- **Multi-language support**: Rust, TypeScript, JavaScript, Python, Go, Java, C,
  C++, C#, Kotlin, Scala, Groovy, Ruby, Swift, Emacs Lisp, Common Lisp, shell
  (sh/bash/zsh/ksh) — plus package manifests. Extensionless scripts are
  recognised by their `#!` line
- **Symbol extraction**: functions, classes, methods, structs, interfaces, traits, enums, constants
- **Relationship tracking**: calls, contains, imports, exports, extends, implements,
  field reads/writes, enum dispatch
- **Impact analysis**: trace the effect of changes through the codebase
- **Coupling analysis**: module dependency graph with fan-in/out and cycles,
  coupling scored on strength × distance × volatility, god-struct ranking, and
  enum dispatch-site discovery
- **Search**: prefix search over symbol names, plus semantic (bm25) search over
  identifier tokens and docstrings
- **Git-aware**: per-symbol blame and per-file churn feed the volatility dimension
- **Advanced code intelligence**:
    - Find call paths between functions
    - Detect unused/dead code
    - Explore class hierarchies
    - Locate all interface implementations
    - Analyze change impact by line range or git ref
- **Honest results**: every list says how much it truncated, every symbol lookup
  says how many definitions shared the name, and `status` reports whether the
  index is current enough to trust
- **Incremental indexing**: only re-indexes changed files using content hashing
- **Dual transport**: stdio (default) and HTTP server modes

## Installation

### Homebrew (macOS & Linux)

```sh
brew tap grahambrooks/symgraph https://github.com/grahambrooks/symgraph
brew install symgraph
```

This installs the `symgraph` binary — one executable carrying both the CLI and
the MCP server (`symgraph serve`) — from the latest GitHub release. Upgrade with `brew upgrade symgraph`. The tap points
at this repository directly, so no separate `homebrew-*` repo is required.

### macOS & Linux (install script)

```sh
curl -fsSL https://raw.githubusercontent.com/grahambrooks/symgraph/main/install.sh | bash
```

To also configure symgraph as an MCP server for Claude Code and Claude Desktop:

```sh
curl -fsSL https://raw.githubusercontent.com/grahambrooks/symgraph/main/install.sh | bash -s -- --mcp
```

Install a specific version:

```sh
SYMGRAPH_VERSION=2026.3.30 curl -fsSL https://raw.githubusercontent.com/grahambrooks/symgraph/main/install.sh | bash
```

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/grahambrooks/symgraph/main/install.ps1 -OutFile install.ps1; .\install.ps1
```

To also configure symgraph as an MCP server for Claude Code and Claude Desktop:

```powershell
irm https://raw.githubusercontent.com/grahambrooks/symgraph/main/install.ps1 -OutFile install.ps1; .\install.ps1 -Mcp
```

Install a specific version:

```powershell
$env:SYMGRAPH_VERSION="2026.3.30"; irm https://raw.githubusercontent.com/grahambrooks/symgraph/main/install.ps1 -OutFile install.ps1; .\install.ps1
```

Both scripts install to `~/.symgraph/bin/` by default. Override with `SYMGRAPH_INSTALL_DIR`.

### Claude Desktop (MCPB Bundle)

Download and install the MCPB bundle for your platform:

| Platform              | Download                                                                                   |
|-----------------------|--------------------------------------------------------------------------------------------|
| macOS (Apple Silicon) | [symgraph-x.x.x-darwin-arm64.mcpb](https://github.com/grahambrooks/symgraph/releases/latest) |
| macOS (Intel)         | [symgraph-x.x.x-darwin-x64.mcpb](https://github.com/grahambrooks/symgraph/releases/latest)   |
| Windows               | [symgraph-x.x.x-windows-x64.mcpb](https://github.com/grahambrooks/symgraph/releases/latest)  |
| Linux                 | [symgraph-x.x.x-linux-x64.mcpb](https://github.com/grahambrooks/symgraph/releases/latest)    |

1. Download the `.mcpb` file for your platform from [Releases](https://github.com/grahambrooks/symgraph/releases/latest)
2. Open Claude Desktop
3. Drag and drop the `.mcpb` file onto Claude Desktop, or use **File > Install MCP Server**
4. Configure the project root when prompted

### From Source

```bash
git clone https://github.com/grahambrooks/symgraph
cd symgraph
make install
```

## Usage

### Index a Codebase

```bash
# Index current directory
symgraph index

# Index specific directory
symgraph index ~/projects/myapp
```

### Start MCP Server

```bash
# Start with stdio transport (for Claude Desktop)
symgraph serve

# Start with HTTP transport
symgraph serve --port 8080
```

### CLI Commands

Almost every MCP tool is also a CLI subcommand (handy for testing and for
agents driven by a CLI skill instead of MCP). Run `symgraph help` for the full
list with arguments and options.

```bash
# Core
symgraph index [path]                 # Index a codebase
symgraph serve [--port <PORT>]        # Start the MCP server (stdio / HTTP)
symgraph status [path]                # Show index statistics
symgraph search <query>               # Find symbols by name
symgraph context <task...>            # Build context for a task
symgraph where [path]                 # Show where the index is stored
symgraph prune                        # Remove stale cached indexes

# Symbol relationships (query the current project's index)
symgraph callers <symbol>             # Who calls this symbol
symgraph callees <symbol>             # What this symbol calls
symgraph references <symbol>          # All references to a symbol
symgraph node <symbol>                # Detailed symbol info
symgraph definition <symbol>          # Source of a symbol, docs included [--context-lines N]
symgraph hierarchy <symbol>           # Parent/child (contains) hierarchy
symgraph implementations <symbol>     # Interface/trait implementations
symgraph file <path>                  # Outline: declarations, one line each [--members]
symgraph grep <pattern>               # Text search, hits grouped by declaration [--path P] [--symbol S] [--literal] [--context N]
symgraph hook pre-read                # Claude Code hook: outline instead of a whole large code file (see below)
symgraph path <from> <to>             # Call path(s) between two symbols
symgraph unused [--ignore-test-callers]  # Dead code (no incoming references)

# Impact, git history & coupling
symgraph impact <symbol> [--churn]    # Change impact + coupling breakdown
symgraph diff-impact [--git-ref REF]  # Impact of a region / diff
symgraph blame <symbol>               # git blame a symbol's definition
symgraph churn [path] [--days N]      # File change frequency (volatility)
symgraph module-graph [--granularity file|dir|module]   # Deps, fan-in/out, cycles
symgraph coupling-score [--churn]     # Rank coupling: strength × distance × volatility
symgraph god-struct [--churn]         # Structs ranked by architectural debt
#   those three report production code only; pass --include-tests to count test code
symgraph dispatch-sites <enum>        # Files that match/switch on an enum
```

Add `--format json` for machine-readable output (supported by every command),
and `--db <path>` to point at a
specific index database. The MCP tools accept the same `format: "json"`
argument — both surfaces render through one shared `ops` layer, so CLI and
server output match.

### Export for software analytics

`symgraph export` writes code-structure records as JSON Lines on stdout, for
every git checkout under a directory laid out `<owner>/<name>`. The records follow the
[software-analytics](https://github.com/grahambrooks/software-analytics) delivery schema,
and insight-collect streams them into insight after each sync:

```sh
symgraph export --mirrors ~/workspace --state ~/.symgraph-export --since 0
```

| Record | One per | Fields |
|---|---|---|
| `coupling_snapshot` | repository | directories, dependencies, cycles, largest cycle and its share, god-structs, dead internal symbols, parse coverage |
| `directory_coupling` | directory | fan-in, fan-out, instability, in a cycle, churn |
| `coupling_edge` | top `--top` directory pairs (default 50) | strength, distance, volatility, impact, edge kinds |
| `god_struct` | top `--top` structs | public and total fields, inbound references, churn, score |
| `change_impact` | commit since the last export (the last `--days` on the first) | files changed, directories touched, direct and transitive dependent directories, reach share, touches a cycle |

The graph is folded to directories, which works the same in every language. Records name the
checked-out commit, so re-sending them is idempotent. A `change_impact` reads its reach off the graph
at the exported commit (`graph_commit`), not at the change's own commit.

Each commit gets a sequence number (`source_seq`), kept in `--state`. A repository is exported
again only when its commit changes, or when its last export is newer than the `--since` cursor:
sent, but not yet confirmed by the caller. Index the checkout you want measured. insight-collect
keeps its mirrors at `origin/HEAD`.

## MCP Tools

Every tool takes an optional `root`: the repository to answer for, as an
absolute path or relative to the server's root (`"emx"`). A file or
directory inside a repository means that repository's git root. Without
it, the server's own root is used, unless that is a workspace of
repositories rather than one project, which is refused with the list of
repositories to pass instead. One server can so answer for every
repository in a workspace; over HTTP, roots are confined to the server's
root.

The first query against a root builds its index when it is empty or from
an older version. Every query then refreshes it first: files deleted from
disk are dropped, changed and new files re-indexed, and references
re-resolved only when something changed, so edits made during a session
show up in the next answer. A refresh that finds nothing changed costs a
walk and a stat per file (tens of milliseconds on a few hundred files);
calls within a second of one share it. `symgraph-status` reports the root
and what the first pass did. `SYMGRAPH_AUTO_INDEX=0` turns both off.

### Core Tools

| Tool                 | Description                                       |
|----------------------|---------------------------------------------------|
| `symgraph-context`    | Build focused code context for a specific task    |
| `symgraph-search`     | Quick symbol search by name                       |
| `symgraph-callers`    | Find all callers of a symbol                      |
| `symgraph-callees`    | Find all callees of a symbol                      |
| `symgraph-impact`     | Impact + inbound coupling breakdown (contract/model/intrusive) |
| `symgraph-node`       | Get detailed symbol information                   |
| `symgraph-definition` | A symbol's source as written, docs included, under a one-line header |
| `symgraph-file`       | A file's outline: declarations, one line each, in source order |
| `symgraph-grep`       | Text search; each hit grouped under the declaration holding it |
| `symgraph-references` | Find all references to a symbol                   |
| `symgraph-reindex`    | Trigger incremental reindexing of changed files   |
| `symgraph-status`     | Get index statistics                              |

### Advanced Tools

| Tool                      | Description                                             |
|---------------------------|---------------------------------------------------------|
| `symgraph-hierarchy`       | Get class/module hierarchy (parent/child relationships) |
| `symgraph-path`            | Find call paths between two symbols                     |
| `symgraph-unused`          | Find unused/dead code with no incoming references       |
| `symgraph-implementations` | Find all implementations of an interface/trait          |
| `symgraph-diff-impact`     | Analyze the impact of changing a specific code region   |

### Git-aware Tools

| Tool               | Description                                              |
|--------------------|---------------------------------------------------------|
| `symgraph-blame`   | Git blame a symbol's definition lines                   |
| `symgraph-churn`   | File change frequency over a recent window (volatility) |

### Coupling Analysis Tools

These fold the resolved graph onto the strength × distance × volatility
framework. Edges come from `accesses` (field reads), `mutates` (field
writes / `&mut`), `imports`, and enum-dispatch `references` — so **run
`symgraph-reindex` after code changes** to populate them. Resolution is
name-based (heuristic), best for ranking hotspots. All accept `format="json"`.

| Tool                      | Description                                                        |
|---------------------------|-------------------------------------------------------------------|
| `symgraph-module-graph`   | Dependency adjacency, fan-in/fan-out, and cycles (SCCs) at a `file`/`dir`/`module` boundary |
| `symgraph-coupling-score` | Rank module-pair coupling by strength × distance × volatility (churn) |
| `symgraph-god-struct`     | Rank structs/classes by pub-field × inbound-refs × churn (architectural debt) |
| `symgraph-dispatch-sites` | Find every file that matches/switches on an enum's members (control coupling) |

### Example Use Cases

**Find dead code for cleanup:**

```
Use symgraph-unused to find all unused functions and classes
```

**Understand function call chains:**

```
Use symgraph-path with from="main" and to="database_query" to see how data flows
```

**Assess change impact:**

```
Use symgraph-diff-impact with file_path="src/auth.rs" start_line=45 end_line=60
to see what would be affected by changes in that region
```

**Explore OOP hierarchies:**

```
Use symgraph-hierarchy with symbol="BaseHandler" to see all parent/child relationships
```

**Find all trait implementations:**

```
Use symgraph-implementations with symbol="Iterator" to find all structs implementing Iterator
```

## Project Setup

Add symgraph to your project in two steps: index your code, then configure your AI tool.

### Step 1: Index Your Project

```bash
cd /path/to/your/project
symgraph index
```

This creates a `.symgraph/` directory containing the SQLite knowledge graph. Add `.symgraph/` to your `.gitignore`.

Re-run `symgraph index` after significant code changes, or use the `symgraph-reindex` MCP tool to incrementally update from within your AI tool.

### Step 2: Configure Your AI Tool

#### One command: `symgraph agent install`

```bash
symgraph agent install --user     # every project: MCP server, skill, pre-read hook
symgraph agent install            # this project only (.mcp.json, .claude/, .cursor/, AGENTS.md)
symgraph agent status [--user]    # what is installed, and which symgraph agents will run
symgraph agent uninstall [--user] # remove exactly what install wrote
```

It wires symgraph into each agent it finds (Claude Code, Cursor, Codex), or
the ones you name with `--claude`, `--cursor` or `--codex`:

| Agent | Project scope | `--user` |
|---|---|---|
| Claude Code | `.mcp.json`, the pre-read hook in `.claude/settings.json`, the skill in `.claude/skills/symgraph/` | `claude mcp add --scope user`, the hook in `~/.claude/settings.json`, the skill in `~/.claude/skills/` |
| Cursor | `.cursor/mcp.json`, `.cursor/rules/symgraph.mdc` | `~/.cursor/mcp.json` |
| Codex | `~/.codex/config.toml`, a managed block in `AGENTS.md` | `~/.codex/config.toml`, `~/.codex/AGENTS.md` |

What it writes and when:

- **It asks before writing.** In a terminal it shows every change as a
  diff and asks once. `--yes` applies without asking. Without a terminal and
  without `--yes`, it shows the diff, writes nothing and exits 2.
  `--dry-run` only shows.
- **Reruns are safe.** It only changes what differs. A rerun after an
  upgrade refreshes the skill and otherwise changes nothing.
- **It leaves the rest alone.** Other hooks, MCP servers, keys and text are
  untouched; `AGENTS.md` changes only inside its `symgraph` block.
  `~/.claude.json` is changed only through `claude mcp`. A file that does not
  parse is reported, never overwritten. `--no-hook` leaves the hook out.
- **It checks which binary runs.** Hooks and MCP entries name `symgraph`, so
  an older binary earlier on `PATH` (a leftover Homebrew install, say) would
  run instead of the one you just built; `install` and `status` warn when that
  happens.
- **Restart running sessions** afterwards: they keep the MCP server they
  started with.

#### Claude Code by hand

Register symgraph as an MCP server for your project:

```bash
cd /path/to/your/project
claude mcp add symgraph -- symgraph serve
```

Or add `.mcp.json` to your project root:

```json
{
  "mcpServers": {
    "symgraph": {
      "type": "stdio",
      "command": "symgraph",
      "args": ["serve"]
    }
  }
}
```

**Optional: Install the `code-intelligence` plugin** for the guided
`/explore-code` skill (plus a SessionStart hook that auto-indexes new projects).
The skill now ships via the [gb-agent-skills](https://github.com/grahambrooks/gb-agent-skills)
plugin marketplace rather than being copied into your project. In Claude Code:

```
/plugin marketplace add grahambrooks/gb-agent-skills
/plugin install code-intelligence@gb-agent-skills
```

The plugin uses [`bx`](https://github.com/grahambrooks/bx) to launch the symgraph
MCP server on demand, so install `bx` first. Once installed, use the skill in
Claude Code:

```
/explore-code how does the authentication middleware work?
/explore-code what would break if I changed the User struct?
```

#### Claude Desktop

**Via MCPB bundle (easiest):**

1. Download the `.mcpb` file for your platform from [Releases](https://github.com/grahambrooks/symgraph/releases/latest)
2. Drag and drop onto Claude Desktop, or use **File > Install MCP Server**
3. Set the project root when prompted

**Via manual config** — add to `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "symgraph": {
      "command": "symgraph",
      "args": ["serve"],
      "env": {
        "SYMGRAPH_ROOT": "/path/to/your/project"
      }
    }
  }
}
```

#### GitHub Copilot

**Per-repository** — add `.copilot/mcp.json` to your project:

```json
{
  "mcpServers": {
    "symgraph": {
      "command": "symgraph",
      "args": ["serve"]
    }
  }
}
```

**VS Code user settings** — add to `settings.json`:

```json
{
  "github.copilot.chat.mcp.servers": {
    "symgraph": {
      "command": "symgraph",
      "args": ["serve"],
      "env": {
        "SYMGRAPH_ROOT": "${workspaceFolder}"
      }
    }
  }
}
```

See [GitHub Copilot MCP documentation](https://docs.github.com/copilot/customizing-copilot/using-model-context-protocol/extending-copilot-chat-with-mcp) for more details.

#### OpenAI Codex

```bash
codex mcp add symgraph --command "symgraph" --args "serve"
```

Or add to `~/.codex/config.toml`:

```toml
[mcp_servers.symgraph]
command = "symgraph"
args = ["serve"]
```

See [OpenAI Codex MCP documentation](https://developers.openai.com/codex/mcp/) for more details.

#### HTTP Mode (Any MCP Client)

For shared or remote setups, run symgraph as an HTTP server:

```bash
symgraph serve --port 8080
```

Then point your MCP client at `http://localhost:8080/mcp`.

### Claude Code: outline before a whole large file

`symgraph hook pre-read` is a `PreToolUse` hook on Claude Code's `Read`. When
the agent reads a code file of 300 lines or more whole (no `offset`/`limit`),
the hook denies the read and gives the file's outline as the reason. The
agent then reads the declaration it needs by its span, or calls
`symgraph-definition` / `symgraph-grep`. A read with `offset` or `limit`
always passes, so `limit: <lines>` reads a file whole on purpose.

The hook fails open. Small files, non-code files, files outside an existing
index, files changed since they were indexed, and any error all let the read
through. It never builds an index. `SYMGRAPH_PRE_READ_LINES` sets the
threshold. `symgraph agent install` adds it; by hand, in `~/.claude/settings.json`:

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Read",
        "hooks": [{ "type": "command", "command": "symgraph hook pre-read 2>/dev/null || true", "timeout": 10 }]
      }
    ]
  }
}
```

### Environment Variables

| Variable             | Description                                   | Default           |
|----------------------|-----------------------------------------------|-------------------|
| `SYMGRAPH_ROOT`      | Project root directory                        | Current directory |
| `SYMGRAPH_DB`        | Explicit index database path (highest priority) | —               |
| `SYMGRAPH_STORAGE`   | Index location strategy: `git` / `cache` / `local` | auto         |
| `SYMGRAPH_IN_MEMORY` | `1` ⇒ ephemeral in-memory index (no disk writes) | off            |
| `SYMGRAPH_AUTO_INDEX`| `0` ⇒ no first-use index and no per-query refresh | on       |
| `SYMGRAPH_AUTH_TOKEN`| Bearer token for HTTP `/mcp`                  | —                 |

### Index Storage

The index is persistent and shared between the CLI and the MCP server, so you
`symgraph index` once and both use it. The location is resolved by this chain
(use `symgraph where` to see what's chosen):

1. **`--db <path>` / `SYMGRAPH_DB`** — explicit override.
2. **`--in-memory` / `SYMGRAPH_IN_MEMORY=1`** — ephemeral (good for long-running
   MCP sessions, CI, and read-only checkouts; rebuilt on start).
3. **`SYMGRAPH_STORAGE`** strategy, or the **auto** default:
   - reuse an existing `.symgraph/` if present (back-compat), else
   - **`git`** → `<git-common-dir>/symgraph/index.db` — co-located with the repo,
     never tracked, **no `.gitignore` entry needed** (the default in a git repo;
     handles worktrees/submodules), else
   - **`cache`** → an OS cache dir keyed by the repo path (for non-git dirs).

`symgraph prune` removes cached indexes whose source repo no longer exists.
`local` storage writes a self-`.gitignore` so even in-tree indexes don't dirty
`git status`.

## Telemetry

symgraph can report its own use as OpenTelemetry traces to any OTLP/HTTP
collector, such as [habit](https://github.com/grahambrooks/habit), an
OpenTelemetry Collector or Jaeger. It is off unless a collector is named.

- **One span per CLI command** (`symgraph <subcommand>`): the subcommand, flag
  *names*, exit code and duration. **One span per MCP tool call**
  (`symgraph mcp <tool>`): the tool name and whether it succeeded. Spans also
  carry `service.version` and the repository's directory name.
- **Never recorded:** argument values, symbol names, queries, paths or file
  contents.
- **Never in the way:** a command exports once at exit, within the timeout
  (500 ms by default); the MCP server exports from a background thread and
  drops spans rather than delay a response.

Configure it with the standard environment variables, or with a `[telemetry]`
table in `$XDG_CONFIG_HOME/symgraph/config.toml` (default
`~/.config/symgraph/config.toml`). The file is for launchers that don't pass
`OTEL_*` on to the programs they start, such as Claude Code's Bash tool and
MCP servers.

```toml
[telemetry]
endpoint = "http://127.0.0.1:4318"   # OTLP/HTTP base URL; /v1/traces is appended
# enabled = false                    # off, whatever the environment says
# service_name = "symgraph"
# timeout_ms = 500
```

| Setting | Effect |
|---|---|
| `OTEL_SDK_DISABLED=true`, or `OTEL_TRACES_EXPORTER` without `otlp` | Off, always. |
| `enabled = false` (file) | Off, even when the environment names an endpoint. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | The traces URL, used as given. Wins over the next two. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | The collector's base URL. Wins over the file's `endpoint`. |
| `endpoint` (file) | The collector's base URL. `enabled = true` with no endpoint anywhere means `http://127.0.0.1:4318`. |
| `OTEL_EXPORTER_OTLP_PROTOCOL=grpc`, or port 4317 | Sent to the same host's OTLP/HTTP port, 4318: symgraph speaks OTLP/HTTP with JSON only. `https://` endpoints turn export off. |
| `OTEL_SERVICE_NAME`, then `service_name` (file) | The service name (default `symgraph`). |
| `OTEL_RESOURCE_ATTRIBUTES`, `OTEL_EXPORTER_OTLP_(TRACES_)HEADERS` | Extra resource attributes and request headers. |
| `OTEL_EXPORTER_OTLP_(TRACES_)TIMEOUT`, then `timeout_ms` (file) | Export timeout in milliseconds (default 500). |

## Architecture

```
symgraph/
├── src/
│   ├── main.rs          # CLI entry point
│   ├── lib.rs           # Core indexing logic
│   ├── types.rs         # Type definitions (Node, Edge, etc.)
│   ├── db/              # SQLite database operations
│   ├── extraction/      # Code extraction (rust-analyzer's parser, tree-sitter)
│   ├── graph/           # Graph traversal algorithms
│   ├── context/         # Context building for AI tasks
│   └── mcp/             # MCP protocol handlers
└── .symgraph/
    └── index.db         # SQLite database (per-project)
```

### Core Concepts

- **Node**: A code symbol (function, class, method, etc.)
- **Edge**: A relationship between nodes (calls, contains, imports, etc.)
- **Knowledge Graph**: The complete set of nodes and edges for a codebase

## Development

### Prerequisites

- Rust 1.70+
- SQLite (bundled via rusqlite)

### Building

```bash
make build           # Release build
make test            # Run tests
make check           # Format, lint, and test (the CI check job)
make hooks           # Install the git hooks (prek)
make install         # Check, then cargo install to ~/.cargo/bin
```

### Project Structure

| Module       | Description                                                |
|--------------|------------------------------------------------------------|
| `types`      | Core type definitions (NodeKind, EdgeKind, Language, etc.) |
| `db`         | SQLite database schema and operations                      |
| `extraction` | Parsing and symbol extraction: Rust by rust-analyzer's parser, the rest by tree-sitter |
| `graph`      | Graph algorithms (callers, callees, impact analysis)       |
| `context`    | Context builder for AI task assistance                     |
| `mcp`        | MCP protocol server implementation                         |

## License

MIT
