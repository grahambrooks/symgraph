# Changelog

Notable changes to symgraph. Versions use CalVer (`YYYY.M.N`).

## Unreleased

Mostly the 2026-09-20 review (`docs/review-2026-09-20.md`), whose through-line
is that several tools answered in a way that read as complete and exact when it
was neither; they now say what they know and what they do not. Plus the
release-pipeline follow-ups to the release-kit v2 adoption in 2026.9.2.

### Changed (agent context cost; breaking for JSON consumers of `definition` and `file`)

Measured over a month of Claude Code transcripts (context-ledger's `ctxl --code`),
fetching a declaration through `definition` cost 64% more than the `grep -n` +
`sed -n` reads it would replace, mostly in output format.

- **`definition` returns the code as written** under one header line
  (`kind \`name\` — file:a-b`): no signature line (the code's first line is it),
  no line-number gutter, and its doc comments and attributes included. Context
  lines default to 0 (was 3). JSON adds `code_start_line`. A short function
  went from 1001 bytes to 597 (514 raw).
- **`file` is an outline**: one line per declaration in source order,
  indented under the declaration holding it (`12-40 function name`). Fields,
  parameters, variables, imports and enum members appear only with `members`
  (`--members`); JSON adds `members_hidden`. A 755-line file's outline went
  from 5.7 KB to 1.8 KB.

### Added

- **Emacs Lisp and Common Lisp**, read by a small S-expression reader rather
  than a grammar: tree-sitter-commonlisp reported errors in 408 of 3,449
  files (SBCL and a set of libraries). Functions, macros, methods, classes,
  structures with their accessors, variables, packages and systems are
  symbols, and so is what a project's own top-level `(def… name …)` macros
  define. Common Lisp names are matched in lower case without their package.
  Macros are not expanded, so a list in a macro's arguments reads as a call.
  `.el`, `.lisp` and `.asd` join the default extensions. The extractor
  version is 8, so existing indexes rebuild once.

- **Swift** (tree-sitter-swift, MIT): structs, classes, enums, actors,
  protocols, extensions, functions, `init`/`deinit`/`subscript`, type
  aliases, imports, inheritance, and calls (`f()`, `self.f()`, `a?.f()`,
  `Point(x:)`, `Array<Int>()`). An extension's members qualify by the type
  it extends (`Circle::more`). Properties are not symbols: a local `let` is
  the same node, and would become a caller. `.swift` joins the default
  extensions, and SwiftPM's `.build` (dependency checkouts, build output)
  the excluded folders, beside `target`. The extractor version is 7, so
  existing indexes rebuild once.

- **`symgraph --version` names the commit of a non-release build**
  (`2026.11.29+d17b6a1`), and `symgraph agent status` shows the version of
  the `symgraph` on PATH. The CalVer changes only at release, so a stale
  `cargo install` printed the same version as a fresh one, and `agent install`
  quietly wrote the old skill embedded in it. Release, crates.io and Homebrew
  builds print the plain version. `make install` now finds the binary when
  cargo's target directory is not `target/`.

- **A qualified name works as the symbol.** `definition EdgeKind::as_str`,
  `callers crate::db::Database::health`, `impact model.NewUI`: every tool that
  takes a symbol picks the one definition a qualified name points to (`::`,
  `.` or `#`; a trailing `()` and a leading `crate`/`self`/`super` are
  dropped). It matches when it is a suffix of the definition's file module
  path plus its qualified name, so `Other::as_str` finds nothing rather than
  any `as_str`. Bare names resolve as before, and when one is ambiguous the
  note lists each alternative's qualified name to pass back.

- **`symgraph-grep` / `symgraph grep <pattern>`**: a text search over the indexed
  files whose hits come back grouped under the declaration holding them (kind,
  name, line span), so the next step is an exact read. Regex or `literal`,
  `ignore_case`, narrowed by `path` or to one `symbol`'s definition; `context`
  lines (default 0) stay inside the declaration; paged with `limit`/`offset`.
- **`symgraph hook pre-read`**: a Claude Code `PreToolUse` hook on `Read`. A
  whole-file read of a code file of 300+ lines (`SYMGRAPH_PRE_READ_LINES`) is
  denied with the file's outline as the reason; any read with `offset` or
  `limit` passes. It fails open — no index, a file changed since it was
  indexed, or any error lets the read through — and never builds an index.
- **`symgraph agent install | uninstall | status`**, ported from colab's
  `agent` command so the two install alike. It wires symgraph into Claude
  Code (MCP server, the pre-read hook, the skill), Cursor (MCP server, a rule)
  and Codex (MCP server, a managed `AGENTS.md` block), for one project or
  with `--user` for all of them. It shows the change as diffs and asks once
  (`--yes` to skip; no terminal and no `--yes` writes nothing and exits 2),
  changes only what it owns, and uninstalls exactly that. `status` also warns
  when the first `symgraph` on `PATH` is not the binary just built.
- The skill covers `grep` and the `file` outline.

### Fixed

- **Rust `impl` items and Go methods are qualified by their owner type.**
  `impl Database { fn health }` is `Database::health` and
  `func (m *UI) Update()` is `UI::Update`; before, both carried only their
  module path, so this repository's six `as_str` methods were all `as_str`
  and a `qualified_name` hint could not pick one. Indexes are rebuilt on
  first use (extractor version 6).

- **A spawned git no longer inherits `GIT_DIR` and its relatives.** Under a
  pre-push hook in a worktree, the export test fixture's `git init`
  re-initialized the real repository as bare. `symgraph export` run from a
  hook had the same exposure.

- **Telemetry: OpenTelemetry traces of symgraph's own use**, to habit or any
  OTLP/HTTP collector. One span per CLI command (subcommand, flag names, exit
  code) and one per MCP tool call (tool name, success); never arguments,
  symbols, queries or paths. Configured by the standard `OTEL_*` variables or
  a `[telemetry]` table in `~/.config/symgraph/config.toml`, for launchers
  that don't pass `OTEL_*` on. Off unless a collector is named. See README
  § Telemetry.
- **Shell scripts** (`.sh`, `.bash`, `.zsh`, `.ksh`): functions and the calls
  between them, so callers, callees and impact work across sourced files.
  Commands that name no project function (`ls`, builtins) resolve to nothing.
- **Scripts found by their `#!` line.** An extensionless file such as
  `bin/deploy` is indexed in the language its interpreter runs (shell, Python,
  JavaScript, Ruby). `IndexConfig::shebang` turns this off or takes the
  caller's own detector (`Shebang::Custom`), so an editor can index a script
  as the language it shows it in. `Extractor::extract_file_as` parses a file
  in a language the caller chose; `watch` now notices edits to such scripts.

- **`symgraph export`**: code-structure records as JSON Lines for every git
  mirror under a directory, in the software-analytics delivery schema
  (`coupling_snapshot`, `directory_coupling`, `coupling_edge`, `god_struct`),
  folded to directories. Each commit gets a sequence number, kept in the
  export's state directory, so a caller's cursor decides what is sent again.
  `change_impact` records each commit since the last export: the directories
  it touched and how many depend on them, directly and through any chain of
  dependencies (its blast radius).

- **Ambiguity reporting.** Every single-symbol result says how many definitions
  shared the name and where the others are. `file` / `qualified_name` (CLI:
  `--file` / `--qualified-name`) narrow the lookup.
- **Truncation reporting and paging.** Every list result carries `total`,
  `shown` and `truncated`, plus the `offset` that gets the next page. `limit` /
  `offset` on the symbol tools and `unused`; `--limit` on `search`.
- **Index provenance and health.** Indexes record the schema, extractor and
  crate version that built them. `status` reports whether the index is current,
  whether the full-text index is intact, how many references went unresolved,
  and what share of names more than one definition answers to.
- **Supply chain.** Both installers now verify the downloaded archive against
  the release's published `SHA256SUMS` before unpacking it — it is about to be
  run on the machine, so the transport alone is not good enough. `cargo deny`
  runs in CI over advisories, licenses, sources and bans.
- **Declared MSRV** of 1.90, verified by a CI job that builds against exactly
  that toolchain.
- **`--format json` on every tool.** `context`, `search`, `blame`, `churn`,
  `diff-impact`, `status` and `reindex` were markdown-only; all 16 request
  types now carry `format`. Blame output is parsed into commit/author/date/line
  fields rather than one opaque string.
- **`symgraph reindex --files a.rs b.rs`** — the targeted mode the MCP tool
  always had, now on the CLI too.
- **`ignore_test_callers`** on `symgraph-unused` (CLI:
  `--ignore-test-callers`), which stops a test-only caller counting as a use
  and so finds production code kept alive by nothing but its own tests.
- **Inheritance extraction.** `symgraph-implementations` had never worked:
  extraction emitted no `implements`/`extends` edges for any language, so the
  tool always answered "none found". It now reads inheritance clauses across
  Rust, Java, TypeScript, JavaScript, Python, C++, C#, Kotlin, Scala, Ruby and
  Groovy. (Go has no declared inheritance to read.) Indexes built before this
  are recognised as stale and rebuild automatically.
- **Import-scoped symbol resolution.** A call now prefers a definition in a
  file the caller imports from over an arbitrary one. On symgraph's own
  codebase this cut arbitrary resolutions by a third.
- **Benchmarks** (`cargo bench`) over full indexing, the no-op incremental
  pass, and graph folding.

### Fixed

- **Generated code no longer shapes the architecture.** Minified and bundled
  files (`.min.js`, `.bundle.js`, or a first line over 2,000 characters) are
  now marked generated, and `module-graph`, `coupling-score` and `god-struct`
  leave generated code out, as they already left out tests. A vendored
  `mermaid.min.js` had been the most depended-on module in a project.
  Indexes rebuild once (extractor v4).

- **Targeted reindex always failed.** `delete_file` dropped `nodes` before
  `unresolved_refs`, which holds a foreign key to it, so every
  `symgraph-reindex` with a file list returned "FOREIGN KEY constraint failed"
  in a warnings field nothing surfaced. Masked until unresolvable references
  began to be kept rather than deleted on every pass.
- **The CLI and the MCP server had drifted.** `search`, `context` and `status`
  had separate CLI implementations, so fixes to a handler did not reach the
  command users run — `context` supported `--format json` the MCP tool did not
  have, and `status` needed its health block written twice. All three now call
  the same functions, and a test runs the binary against the handler to keep
  it that way.
- **`symgraph-god-struct` credited every struct with its namesakes' fields.**
  The field lookup keyed on the struct's *name*, so in a codebase with 80
  types called `Struct` each of them was reported with all 80 types' fields.
  On a 2,000-file corpus this moved 2,857 of 4,548 rows — `Build` was listed
  with 467 fields against an actual 40 — which put whichever name was most
  duplicated at the top of a report meant to rank architectural debt. Fields
  are now reached through the `contains` edge from a specific struct, so every
  changed row is one that shares its name with another, and no uniquely-named
  struct changed at all.
- **Calls resolved to things that cannot be called.** Name-based resolution
  matched a reference to a definition by name alone, with no check that the
  two were compatible, so a call could land on a *field*, module, import or
  enum member that happened to share the callee's name. On symgraph's own
  index that was 603 of 3777 `calls` edges (16%), and they fed fan-in/fan-out,
  the coupling score and cycle detection as real dependencies. A reference now
  only resolves to a kind it could denote; with no compatible candidate it
  stays unresolved, which the health report counts, rather than resolving to
  something wrong. On symgraph's own index every `calls` edge now points at a
  function — and there are *more* of them (3563 vs 3174), because the filter
  re-points a reference at the right callable instead of dropping it.
- **Symbol resolution was non-deterministic.** A name shared by several
  definitions resolved to whichever row SQLite happened to return, and the
  choice could change between reindexes. Resolution now prefers production code
  over tests and generated code, with a stable tiebreak.
- **Callers and callees double-counted.** A function calling its target three
  times appeared three times and filled three slots of the page. The queries
  also had a `LIMIT` with no `ORDER BY`, so which subset came back was arbitrary.
- **The reindex guard did not work over HTTP.** Each session got its own flag
  over a shared database, so two clients could each start a full rebuild.
- **Git subprocesses had no timeout.** A stalled `git` hung the tool call
  indefinitely, in one case while holding the database read lock.
- **Paths were keyed on the native separator.** On Windows the index stored
  `src\foo.rs` while every caller passed `src/foo.rs`, so lookups by path found
  nothing.
- **Tool failures looked like successes.** Errors were returned as result text
  beginning `"Error: "`; they now set the MCP `isError` flag.
- **The server held a lock that was unsound to share.** The database was
  wrapped in an `RwLock` behind an `unsafe impl Sync`; two concurrent readers
  calling into rusqlite's statement cache is a data race. It is a `Mutex` now,
  and the crate contains no `unsafe` code.
- **Tool calls blocked the async runtime.** Handlers ran their synchronous
  SQLite and git work directly on a tokio worker thread, so one slow call
  stalled every other HTTP session. They run on the blocking pool now.
- **Partial parses were invisible.** tree-sitter recovers from syntax errors
  rather than failing, so half-parsed files were indexed with no signal. They
  are now flagged and counted. A size cap (2 MiB) skips files too large to be
  worth parsing.
- **Intel Macs got a binary they could not run.** The macOS archive was built
  only for arm64. The release now builds `x86_64-apple-darwin` natively on an
  Intel runner, so each macOS archive really is for the architecture it names.
  (The `darwin-universal` **MCPB bundle** is still arm64-only — see Known
  limitations.)
- **`git log` mis-keyed non-ASCII paths**, so churn read zero for those files.
- `make release` used BSD-only `sed -i ''` and could only be run from macOS.
- A tag whose version did not match `Cargo.toml` produced a GitHub release
  that then failed to publish to crates.io, leaving the two out of step. The
  tag is now the single source of the version: it is stamped into `Cargo.toml`
  during the build, so the two cannot disagree.
- **The next release would not have built.** `.release.env` still listed
  `symgraph-cli` in `BINS` after the binaries were merged, and that value is
  passed to the build as `--bin`; every leg of the five-target matrix would
  have failed on a target that no longer exists.

### Changed

- **Rust is parsed by rust-analyzer's parser** (`ra_ap_syntax`) instead of
  tree-sitter-rust, which is gone; every other language stays on tree-sitter.
  Measured against the old extractor on the Cargo registry's 122,871 `.rs`
  files: 5,350 that tree-sitter read with syntax errors (macro-heavy code,
  mostly), and so indexed partially, now parse cleanly, against 51 the other
  way, in 144 s against 311 s. On files both parse, the symbols are the same
  ones except where tree-sitter-rust's shape was wrong:
  - **Docstrings** belong to their item. Docs above an attribute
    (`/// …` then `#[derive(…)]`) were missed; `//!` module docs and
    blank-line-separated `// --- section ---` banners were taken as the next
    item's.
  - **`is_async` / `is_static`** come from the declaration. They were read
    off the whole text, so a function whose body held `async move` or a
    trait with an `async fn` was async, and one with a local `static` static.
  - **`is_test`** no longer spreads from a `#[cfg(test)]` anywhere in the
    preceding item.
  - **Calls**: a turbofish method call is `collect`, not `collect::<Vec<_>>`
    plus a field read of `collect`; qualified macros (`serde_json::json!`,
    `anyhow::bail!`) are calls; a closure called in place no longer makes a
    name of its source text.
  - **Enum dispatch** takes struct-variant patterns (`Event::Key { .. }`,
    previously the enum `Event`) and no longer counts macro or type paths
    inside a match.
  - `self: &mut T` is a `&mut` parameter; a syntax error is reported at its
    own line, not line 1.
  - A `const _: () = { … }` block is no longer a symbol named `_`, so what it
    holds is qualified by its own names; nor is a bare `use x;` an Import
    symbol (it is still an import edge).

  The extractor version is now 5, so an index built before reports itself
  stale until it is rebuilt.

- **rmcp 3.** The MCP server is built on rmcp 3.7 (from 2.2). Tools, the
  stdio and HTTP transports, and the advertised capabilities are unchanged;
  rmcp 3 adds support for the 2026-07-28 protocol version, which it serves
  statelessly over HTTP (older versions still get sessions).

- **Breaking: one binary instead of two.** `symgraph-cli` is gone; everything
  it did is in `symgraph`, and `symgraph serve` runs the MCP server. The two
  had drifted — `serve` existed only in `symgraph`, while `reindex`, `watch`,
  `completions` and `man` existed only in `symgraph-cli`, and `index` meant a
  full rebuild in one and an incremental pass in the other. A CLI-only build
  is now the same binary without the `server` feature, which is what the split
  was supposed to provide and did not: the two binaries were the same size
  either way, and every release shipped both.
  - `symgraph reindex`, `watch`, `completions` and `man` now exist — they were
    missing from the binary the MCP bundle and installers actually deliver.
  - `symgraph index` is now incremental (it was a full rebuild); `symgraph
    reindex` is the full rebuild. On a fresh checkout both do the same work.
  - Update any script calling `symgraph-cli` to call `symgraph`. The
    installers remove a stale `symgraph-cli` from their install directory.
- **Breaking: the coupling tools exclude test code by default.**
  `symgraph-module-graph`, `symgraph-coupling-score` and `symgraph-god-struct`
  folded test code into the architecture graph — a third of the edges on
  symgraph's own index — so a test file read as a module every production
  module depended on, and fan-in, the coupling ranking and cycle membership
  were all computed over it. They now report production code; `include_tests`
  (CLI: `--include-tests`) restores the old behaviour, and each report states
  which scope it used. Every other tool is unchanged: `symgraph-callers` and
  `symgraph-references` still show test callers, which is usually the point.
- **Breaking (JSON output):** `count` on `callers`, `callees` and `unused` is
  replaced by `total`, `shown` and `truncated`. `count` meant "how many we
  returned" but read as "how many exist".
- Incremental indexing refuses a stale index rather than mixing old and new
  extraction semantics; `symgraph index` detects this and rebuilds.

### Performance

- **Indexing was quadratic; it no longer is.** Reference resolution ranked
  every definition sharing a name for *every* reference to that name, so its
  cost grew with the product of the two — and the query was written out three
  times, so SQLite evaluated it three times per reference. At 4,000 files of
  real Rust, `new` had 1,482 definitions and a reference to it cost 1,050 µs
  against 1.6 µs for a unique name. The preference ladder is now resolved as
  three materialised tiers, the last of which is keyed on `(name, kind)` and
  computed once for the whole index rather than once per reference.

  | files | before | after |
  |---:|---:|---:|
  | 2,000 | 24.7 s | 5.8 s |
  | 4,000 | 97.3 s | 12.8 s |
  | 8,000 | 511.1 s | 39.6 s |

  O(n^2.02) → O(n^1.41). Projected at 100,000 files: ~23 hours → ~23 minutes.
  The resolved edge set is byte-identical, verified by diffing the full edge
  dump at 2,000 and 4,000 files. See
  [ADR 0002](docs/adr/0002-tiered-reference-resolution.md), and
  [ADR 0001](docs/adr/0001-storage-engine.md) for why the storage engine was
  not the problem.
- **A resolution index on `nodes(name, file_path, is_test, is_generated,
  start_line)`.** Reference resolution's three tier queries went from 35.2 s
  to 1.0 s on an 8,000-file index; end to end that is 39.6 s → 35.2 s, and the
  fitted scaling exponent drops from 1.41 to 1.27. It costs a little at small
  repositories, where resolution is trivial and the index is pure write
  overhead (500 files: 0.8 s → 1.3 s). `idx_nodes_name` became a strict prefix
  of the new index and is dropped, which existing indexes pick up on open —
  13 MB back on an 8,000-file index.
- **`symgraph-god-struct` was quadratic too, for a different reason.** It
  looped over every struct issuing a field lookup plus one incoming-edge query
  per struct and per field. One aggregate query replaces the loop: **98.6 s →
  0.76 s** at 4,000 files (130×), and 8,000 files now answers in 1.0 s.
- Indexing streams in chunks rather than holding the whole repository in
  memory.
- A no-op incremental pass skips reading and hashing files whose size and mtime
  are unchanged.
- Reference resolution is one set-based statement per phase instead of several
  queries per reference.
- Coupling analysis aggregates edges in SQL — 581 rows instead of 7711 on
  symgraph's own index, and the ratio grows with the codebase.
- Reindexing named files no longer walks the whole tree.

### Known limitations

- **Symbol resolution is still name-based.** It is deterministic, it reports
  its own ambiguity, it prefers a file the caller imports from, and it no
  longer resolves a reference to a kind it could not denote — but a method
  call on a receiver whose type cannot be inferred still matches any
  same-named definition. On symgraph's own codebase 10.6% of names are shared
  by more than one definition (`status` reports this for yours), and 216 of
  837 cross-file calls between production files (26%) resolve to a file the
  caller does not import.
  Import scoping also cannot rescue an import that is itself ambiguous.
- **Treat `module-graph` cycles as a prompt, not a verdict.** Those remaining
  mis-resolved edges are enough to merge modules that are not really cyclic:
  symgraph's own graph still reports one cycle spanning 33 of 39 files. Fan-in,
  fan-out and the coupling ranking are reliable; SCC membership is not.
- **The `darwin-universal` MCPB bundle carries the arm64 binary only** and will
  not run on an Intel Mac. The per-architecture bundles (`darwin-x64`,
  `darwin-arm64`) and every `.tar.gz` archive are built for the architecture
  they name — prefer those.
- Groovy parses partially: `tree-sitter-groovy` 0.1.2 rejects idiomatic
  semicolon-free statements. Symbols are still recovered.

## 2026.9.2

- **Adopted release-kit v2** as the release pipeline: the tag is the version
  and is stamped into `Cargo.toml` during the build, `SHA256SUMS` is published
  for every archive, the Homebrew formula is generated rather than hand-edited,
  and each job asks for only the permissions it needs. Repo-specific settings
  live in `.release.env`; `release.yml` and `scripts/release.py` are shared
  across repositories and should not be edited here.
- **Archive names changed** to `symgraph-v<version>-<rust target triple>`
  (for example `symgraph-v2026.9.2-aarch64-apple-darwin.tar.gz`). The install
  scripts fall back to the old `symgraph-<version>-<os>-<arch>` names, so
  pinning an older version still works.

## 2026.9.1

- Dependency update: tree-sitter 0.27.

## 2026.8.1

- Re-release of 2026.7.21 with no source changes; its binaries report
  `2026.7.21`, which is the drift the tag-driven versioning above fixes.

## 2026.7.21

- Homebrew formula and release process.
- Lean `symgraph-cli` binary that builds without the MCP server stack.
- Improved pre-commit checks.

## 2026.7.5

- Dependency updates.

## 2026.6.20

- Earlier releases predate this changelog; see the git history.
