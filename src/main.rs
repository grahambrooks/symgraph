//! symgraph: semantic code intelligence — one binary, CLI and MCP server.
//!
//! Every query and analysis command, plus `serve` for the MCP server. The
//! server stack (rmcp/axum/tokio) is behind the `server` feature, so a lean
//! CLI-only build is the same binary without that one command:
//!
//! ```sh
//! cargo build --release                                   # CLI + MCP server
//! cargo build --release --no-default-features -F sqlite    # CLI only
//! ```
//!
//! This used to be two binaries, `symgraph` and `symgraph-cli`. They shared
//! ~270 lines verbatim and had drifted: `serve` existed only in one,
//! `reindex`/`watch`/`completions`/`man` only in the other, and `index` meant
//! a full rebuild in one and an incremental pass in the other. One dispatch
//! table cannot drift from itself.

#[cfg(feature = "server")]
mod server;

use std::env;
use std::io::Write;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::Result;
use tracing::Level;
use tracing_subscriber::FmtSubscriber;

use symgraph::cli::{
    OutputFormat, canonicalize_path, index_command, open_project_database, print_unsupported_types,
    prune_command, tools, where_command,
};
use symgraph::{IndexConfig, index_codebase};

const BIN: &str = "symgraph";

// ---------------------------------------------------------------------------
// Command catalog — the single source of truth for dispatch, help,
// completions, and the man page. Keeping one table means the three generated
// surfaces can never drift out of sync with what the binary actually accepts.
// ---------------------------------------------------------------------------

struct Command {
    name: &'static str,
    args: &'static str,
    /// One-line summary used in help, completions, and the man page.
    help: &'static str,
}

struct Group {
    title: &'static str,
    commands: &'static [Command],
}

/// `serve` exists only when the server stack is compiled in. Declaring the
/// group's contents per-build keeps `help`, completions and the man page from
/// advertising a command a lean build does not have.
#[cfg(feature = "server")]
#[rustfmt::skip]
const SERVER_COMMANDS: &[Command] = &[
    Command { name: "serve", args: "[--port N] [--bind ADDR] [--in-memory]", help: "Run the MCP server (stdio by default)" },
];
#[cfg(not(feature = "server"))]
const SERVER_COMMANDS: &[Command] = &[];

#[rustfmt::skip]
const GROUPS: &[Group] = &[
    Group {
        title: "SERVER",
        commands: SERVER_COMMANDS,
    },
    Group {
        title: "CORE COMMANDS",
        commands: &[
            Command { name: "index", args: "[PATH]", help: "Incrementally update the index (only changed files)" },
            Command { name: "reindex", args: "[PATH] [--files F...]", help: "Full rebuild, or re-index just the named files" },
            Command { name: "watch", args: "[PATH] [--interval SECS]", help: "Re-index on file changes until interrupted" },
            Command { name: "status", args: "[PATH]", help: "Show index statistics (files, symbols, languages)" },
            Command { name: "search", args: "<QUERY> [--semantic] [--limit N]", help: "Find symbols whose name matches QUERY" },
            Command { name: "context", args: "<TASK...> [--limit N]", help: "Build focused context for a coding task" },
            Command { name: "where", args: "[PATH]", help: "Show where this project's index is stored" },
            Command { name: "prune", args: "[--max-age-days N]", help: "Delete stale cached indexes" },
        ],
    },
    Group {
        title: "SYMBOL COMMANDS",
        commands: &[
            Command { name: "callers", args: "<SYMBOL> [--file F] [--limit N] [--offset N]", help: "Functions/methods that call SYMBOL" },
            Command { name: "callees", args: "<SYMBOL> [--file F] [--limit N] [--offset N]", help: "Functions/methods that SYMBOL calls" },
            Command { name: "references", args: "<SYMBOL> [--file F] [--limit N]", help: "All references to SYMBOL" },
            Command { name: "node", args: "<SYMBOL>", help: "Detailed info about a symbol" },
            Command { name: "definition", args: "<SYMBOL> [--context-lines N]", help: "Source of SYMBOL" },
            Command { name: "hierarchy", args: "<SYMBOL>", help: "Parent/child (contains) hierarchy" },
            Command { name: "implementations", args: "<SYMBOL>", help: "Implementations of an interface/trait" },
            Command { name: "file", args: "<PATH> [--members]", help: "Outline of a file: its declarations, one line each" },
            Command { name: "grep", args: "<PATTERN> [--path P] [--symbol S] [--literal] [--ignore-case] [--context N] [--limit N] [--offset N]", help: "Text search, hits grouped by the declaration holding them" },
            Command { name: "path", args: "<FROM> <TO>", help: "Call path(s) from FROM to TO" },
            Command { name: "unused", args: "[--limit N] [--offset N] [--ignore-test-callers]", help: "Symbols with no incoming references (dead code)" },
        ],
    },
    Group {
        title: "ANALYSIS COMMANDS",
        commands: &[
            Command { name: "impact", args: "<SYMBOL> [--churn] [--days N]", help: "Change impact + coupling breakdown" },
            Command { name: "diff-impact", args: "[--file F --start N --end N --git-ref REF]", help: "Impact of a region/diff" },
            Command { name: "blame", args: "<SYMBOL>", help: "git blame over a symbol's definition lines" },
            Command { name: "churn", args: "[PATH] [--days N] [--limit N]", help: "File change frequency (volatility)" },
            Command { name: "module-graph", args: "[--granularity file|dir|module] [--churn] [--include-tests] [--limit N]", help: "Module dependency graph: fan-in/out + cycles (tests excluded)" },
            Command { name: "coupling-score", args: "[--granularity ...] [--churn] [--include-tests] [--limit N]", help: "Rank coupling by strength × distance × volatility (tests excluded)" },
            Command { name: "god-struct", args: "[--churn] [--include-tests] [--limit N]", help: "Structs ranked by architectural debt (tests excluded)" },
            Command { name: "dispatch-sites", args: "<ENUM>", help: "Files that match/switch on an enum's members" },
        ],
    },
    Group {
        title: "COLLECTION",
        commands: &[
            Command { name: "export", args: "--mirrors DIR --state DIR [--since N] [--top N] [--days N]", help: "Code-structure records (JSON Lines) for every mirror under DIR/<owner>/<name>" },
        ],
    },
    Group {
        title: "TOOLING",
        commands: &[
            Command { name: "agent", args: "<install|uninstall|status> [--user] [--claude] [--cursor] [--codex] [--no-hook] [-C DIR] [--dry-run] [--yes]", help: "Wire symgraph into Claude Code, Cursor or Codex: MCP server, skill, hook" },
            Command { name: "hook", args: "pre-read", help: "Claude Code PreToolUse hook: answer a whole-file Read of a large code file with its outline" },
            Command { name: "completions", args: "<bash|zsh|fish>", help: "Print a shell completion script" },
            Command { name: "man", args: "", help: "Print a roff man page for symgraph" },
            Command { name: "help", args: "", help: "Show this help" },
            Command { name: "version", args: "", help: "Show the version" },
        ],
    },
];

/// Flat list of every command name, for shell completion.
fn all_command_names() -> Vec<&'static str> {
    GROUPS
        .iter()
        .flat_map(|g| g.commands.iter().map(|c| c.name))
        .collect()
}

// ---------------------------------------------------------------------------
// Argument helpers (mirrors the hand-rolled parsing in src/main.rs).
// ---------------------------------------------------------------------------

/// First positional argument at `idx` that isn't a `--flag`.
fn positional(args: &[String], idx: usize) -> Option<&str> {
    args.get(idx)
        .map(|s| s.as_str())
        .filter(|s| !s.starts_with("--"))
}

/// Required positional argument; prints `usage` and returns None if absent.
fn need(args: &[String], idx: usize, usage: &str) -> Option<String> {
    match positional(args, idx) {
        Some(s) => Some(s.to_string()),
        None => {
            eprintln!("Usage: {BIN} {usage}");
            None
        }
    }
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn flag_u32(args: &[String], name: &str) -> Option<u32> {
    flag_value(args, name).and_then(|s| s.parse().ok())
}

fn flag_u64(args: &[String], name: &str) -> Option<u64> {
    flag_value(args, name).and_then(|s| s.parse().ok())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// Send `tracing` output to a file beside the index when one is available,
/// and to stderr otherwise.
///
/// Indexing can run in the background, and its progress logs must not land in
/// the working tree or interleave with `--format json` on stdout.
fn setup_logging(log_file: Option<&std::path::Path>) {
    let builder = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .with_target(false);
    match log_file.and_then(|p| std::fs::File::create(p).ok()) {
        Some(file) => {
            let subscriber = builder
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .finish();
            tracing::subscriber::set_global_default(subscriber).ok();
        }
        None => {
            let subscriber = builder.with_writer(std::io::stderr).finish();
            tracing::subscriber::set_global_default(subscriber).ok();
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    // Hooks run on every tool call they guard, so they skip everything else:
    // no telemetry span, no tracing, no index refresh.
    if args.get(1).is_some_and(|a| a == "hook") {
        run_hook(&args);
        return Ok(());
    }
    // Telemetry (src/telemetry.rs): off unless the environment or the user
    // config file names a collector. The MCP server exports off its request
    // path; a CLI command exports its one span at exit.
    symgraph::telemetry::init(args.get(1).is_some_and(|a| a == "serve"));
    symgraph::telemetry::start_command(&args, &all_command_names());
    let result = run(args);
    symgraph::telemetry::finish_command(if result.is_ok() { 0 } else { 1 });
    result
}

/// `symgraph hook <name>`. A hook must never block the tool it guards:
/// whatever happens it prints a decision or nothing, and exits 0.
fn run_hook(args: &[String]) {
    match positional(args, 2) {
        Some("pre-read") => {
            let mut input = String::new();
            if std::io::Read::read_to_string(&mut std::io::stdin(), &mut input).is_ok()
                && let Some(out) = symgraph::cli::hook::pre_read(&input)
            {
                println!("{out}");
            }
        }
        _ => {
            eprintln!(
                "Usage: {BIN} hook pre-read   (Claude Code PreToolUse hook on Read; JSON on stdin)"
            );
            std::process::exit(2);
        }
    }
}

/// Exit with `code`, recording it on the command's span first.
fn exit(code: i32) -> ! {
    symgraph::telemetry::finish_command(code);
    std::process::exit(code)
}

fn run(mut args: Vec<String>) -> Result<()> {
    if args.len() < 2 {
        print_usage();
        return Ok(());
    }

    // Global `--db <path>` override: seeds SYMGRAPH_DB (consulted first by the
    // path resolver). Strip the flag+value so positional parsing is unaffected.
    if let Some(i) = args.iter().position(|a| a == "--db")
        && i + 1 < args.len()
    {
        // SAFETY: first thing `main` does after collecting args, before
        // tracing, the async runtime or any other thread exists.
        unsafe { env::set_var("SYMGRAPH_DB", &args[i + 1]) };
        args.drain(i..=i + 1);
    }

    // Global `--format <text|json>` for command output (default: text).
    let mut format = OutputFormat::Text;
    if let Some(i) = args.iter().position(|a| a == "--format") {
        match args.get(i + 1).map(|s| OutputFormat::parse(s)) {
            Some(Some(f)) => {
                format = f;
                args.drain(i..=i + 1);
            }
            _ => {
                eprintln!("Invalid or missing value for --format (expected: text | json)");
                exit(2);
            }
        }
    }

    match args[1].as_str() {
        // ---- MCP server ----
        #[cfg(feature = "server")]
        "serve" => {
            let port = args
                .iter()
                .position(|a| a == "--port")
                .and_then(|i| args.get(i + 1))
                .and_then(|p| p.parse::<u16>().ok());

            // Explicit bind override (e.g. `--bind 0.0.0.0:8080`). Takes
            // precedence over --port when both are given.
            let bind = args
                .iter()
                .position(|a| a == "--bind")
                .and_then(|i| args.get(i + 1))
                .cloned();

            let in_memory = args.iter().any(|a| a == "--in-memory");
            let auth_token = env::var("SYMGRAPH_AUTH_TOKEN")
                .ok()
                .filter(|s| !s.is_empty());

            match (bind, port) {
                (Some(bind), _) => server::start_http(server::HttpConfig {
                    bind,
                    in_memory,
                    auth_token,
                })?,
                (None, Some(port)) => server::start_http(server::HttpConfig {
                    bind: format!("127.0.0.1:{}", port),
                    in_memory,
                    auth_token,
                })?,
                (None, None) => server::start_stdio(in_memory)?,
            }
        }
        // Say why rather than "unknown command": a lean build is a deliberate
        // choice someone made, and the fix is to install the default build.
        #[cfg(not(feature = "server"))]
        "serve" => {
            eprintln!(
                "This build of {BIN} has no MCP server: it was compiled without the \
                 `server` feature.\nInstall the default build, or rebuild with \
                 `cargo build --release`."
            );
            exit(2);
        }

        // ---- indexing ----
        "index" => {
            let path = positional(&args, 2).unwrap_or(".");
            setup_logging(symgraph::cli::index_log_path(path).ok().as_deref());
            index_incremental(path, format)?;
        }
        "reindex" => {
            // `--files a.rs b.rs` is the targeted mode of the symgraph-reindex
            // tool; with no files it is a full clean rebuild of PATH.
            let files: Vec<String> = args
                .iter()
                .position(|a| a == "--files")
                .map(|i| {
                    args[i + 1..]
                        .iter()
                        .take_while(|a| !a.starts_with("--"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if files.is_empty() {
                let path = positional(&args, 2).unwrap_or(".");
                setup_logging(symgraph::cli::index_log_path(path).ok().as_deref());
                index_command(path, format)?;
            } else {
                tools::reindex_files(".", files, format)?;
            }
        }
        "watch" => {
            let path = positional(&args, 2).unwrap_or(".").to_string();
            let interval = flag_u64(&args, "--interval")
                .filter(|s| *s > 0)
                .unwrap_or(2);
            watch_command(&path, interval, format)?;
        }
        "status" => {
            let path = positional(&args, 2).unwrap_or(".");
            tools::status(path, format)?;
        }
        "where" => {
            let path = positional(&args, 2).unwrap_or(".");
            where_command(path, format)?;
        }
        "prune" => {
            prune_command(flag_u64(&args, "--max-age-days"), format)?;
        }
        "search" => {
            if args.len() < 3 {
                eprintln!("Usage: {BIN} search <query> [--limit N]");
                eprintln!("  <query> is a symbol name or partial name; quote it if it has spaces.");
                return Ok(());
            }
            tools::search(
                ".",
                &args[2],
                has_flag(&args, "--semantic"),
                flag_u32(&args, "--limit"),
                format,
            )?;
        }
        "context" => {
            if args.len() < 3 {
                eprintln!("Usage: {BIN} context <task...>");
                eprintln!("  <task...> is a free-text description of what you want to work on.");
                return Ok(());
            }
            let task = args[2..].join(" ");
            tools::context(".", &task, flag_u32(&args, "--limit"), format)?;
        }

        // ---- symbol relationships ----
        "callers" => {
            if let Some(s) = need(&args, 2, "callers <symbol>") {
                tools::callers(".", &tools::SymbolQuery::from_args(&s, &args), format)?;
            }
        }
        "callees" => {
            if let Some(s) = need(&args, 2, "callees <symbol>") {
                tools::callees(".", &tools::SymbolQuery::from_args(&s, &args), format)?;
            }
        }
        "node" => {
            if let Some(s) = need(&args, 2, "node <symbol>") {
                tools::node(".", &tools::SymbolQuery::from_args(&s, &args), format)?;
            }
        }
        "references" => {
            if let Some(s) = need(&args, 2, "references <symbol>") {
                tools::references(".", &tools::SymbolQuery::from_args(&s, &args), format)?;
            }
        }
        "definition" => {
            if let Some(s) = need(&args, 2, "definition <symbol> [--context-lines N]") {
                tools::definition(
                    ".",
                    &tools::SymbolQuery::from_args(&s, &args),
                    flag_u32(&args, "--context-lines"),
                    format,
                )?;
            }
        }
        "hierarchy" => {
            if let Some(s) = need(&args, 2, "hierarchy <symbol>") {
                tools::hierarchy(".", &tools::SymbolQuery::from_args(&s, &args), format)?;
            }
        }
        "implementations" => {
            if let Some(s) = need(&args, 2, "implementations <symbol>") {
                tools::implementations(".", &tools::SymbolQuery::from_args(&s, &args), format)?;
            }
        }
        "unused" => {
            tools::unused(
                ".",
                flag_u32(&args, "--limit"),
                flag_u32(&args, "--offset"),
                has_flag(&args, "--ignore-test-callers"),
                format,
            )?;
        }
        "file" => {
            if let Some(f) = need(&args, 2, "file <path> [--members]") {
                tools::file(".", &f, has_flag(&args, "--members"), format)?;
            }
        }
        "grep" => {
            if let Some(pattern) = need(
                &args,
                2,
                "grep <pattern> [--path P] [--symbol S] [--literal] [--ignore-case] [--context N]",
            ) {
                let req = symgraph::mcp::GrepRequest {
                    pattern,
                    literal: Some(has_flag(&args, "--literal")),
                    ignore_case: Some(has_flag(&args, "--ignore-case") || has_flag(&args, "-i")),
                    path: flag_value(&args, "--path"),
                    symbol: flag_value(&args, "--symbol"),
                    file: flag_value(&args, "--file"),
                    qualified_name: flag_value(&args, "--qualified-name"),
                    context: flag_u32(&args, "--context"),
                    limit: flag_u32(&args, "--limit"),
                    offset: flag_u32(&args, "--offset"),
                    format: None,
                    root: None,
                };
                tools::grep(".", req, format)?;
            }
        }
        "path" => match (positional(&args, 2), positional(&args, 3)) {
            (Some(from), Some(to)) => tools::path_between(".", from, to, format)?,
            _ => eprintln!("Usage: {BIN} path <from> <to>"),
        },

        // ---- impact / change analysis ----
        "impact" => {
            if let Some(s) = need(&args, 2, "impact <symbol> [--churn] [--days N]") {
                tools::impact(
                    ".",
                    &tools::SymbolQuery::from_args(&s, &args),
                    format,
                    has_flag(&args, "--churn"),
                    flag_u32(&args, "--days"),
                )?;
            }
        }
        "diff-impact" => {
            tools::diff_impact(
                ".",
                flag_value(&args, "--file"),
                flag_u32(&args, "--start"),
                flag_u32(&args, "--end"),
                flag_value(&args, "--git-ref"),
                format,
            )?;
        }

        // ---- git history ----
        "blame" => {
            if let Some(s) = need(&args, 2, "blame <symbol>") {
                tools::blame(".", &tools::SymbolQuery::from_args(&s, &args), format)?;
            }
        }
        "churn" => {
            tools::churn(
                ".",
                positional(&args, 2).map(|s| s.to_string()),
                flag_u32(&args, "--days"),
                flag_u32(&args, "--limit"),
                format,
            )?;
        }

        // ---- collection ----
        "export" => {
            let (Some(mirrors), Some(state)) =
                (flag_value(&args, "--mirrors"), flag_value(&args, "--state"))
            else {
                eprintln!(
                    "Usage: {BIN} export --mirrors DIR --state DIR [--since N] [--top N] [--days N]"
                );
                exit(2);
            };
            let opts = symgraph::cli::export::ExportOptions {
                mirrors: mirrors.into(),
                state: state.into(),
                since: flag_u64(&args, "--since").unwrap_or(0),
                top: flag_u32(&args, "--top").unwrap_or(50) as usize,
                churn_days: flag_u32(&args, "--days").unwrap_or(90),
            };
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            let s = symgraph::cli::export::export(&opts, &mut out)?;
            eprintln!(
                "symgraph export: {} repositories, {} exported, {} unchanged, {} failed, {} records",
                s.repositories, s.exported, s.unchanged, s.failed, s.records
            );
        }

        // ---- coupling & architecture ----
        "module-graph" => {
            tools::module_graph(
                ".",
                flag_value(&args, "--granularity"),
                has_flag(&args, "--churn"),
                flag_u32(&args, "--days"),
                has_flag(&args, "--include-tests"),
                flag_u32(&args, "--limit"),
                format,
            )?;
        }
        "coupling-score" => {
            tools::coupling_score(
                ".",
                flag_value(&args, "--granularity"),
                has_flag(&args, "--churn"),
                flag_u32(&args, "--days"),
                has_flag(&args, "--include-tests"),
                flag_u32(&args, "--limit"),
                format,
            )?;
        }
        "god-struct" => {
            tools::god_struct(
                ".",
                has_flag(&args, "--churn"),
                flag_u32(&args, "--days"),
                has_flag(&args, "--include-tests"),
                flag_u32(&args, "--limit"),
                format,
            )?;
        }
        "dispatch-sites" => {
            if let Some(s) = need(&args, 2, "dispatch-sites <enum>") {
                tools::dispatch_sites(".", &s, format)?;
            }
        }

        // ---- tooling ----
        "agent" => {
            let options =
                symgraph::cli::agent::parse(&args[2..], matches!(format, OutputFormat::Json))?;
            let code = symgraph::cli::agent::run(&options)?;
            if code != 0 {
                exit(code);
            }
        }
        "completions" => match positional(&args, 2) {
            Some(shell) => print_completions(shell)?,
            None => {
                eprintln!("Usage: {BIN} completions <bash|zsh|fish>");
                exit(2);
            }
        },
        "man" => print_man_page(),

        "help" | "--help" | "-h" => print_usage(),
        "--version" | "-V" | "version" => print_version(),
        cmd => {
            eprintln!("Unknown command: {}", cmd);
            print_usage();
            exit(2);
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Incremental indexing + watch
// ---------------------------------------------------------------------------

/// Incrementally update the project index in place: only files whose content
/// hash changed are re-parsed. Unlike `reindex` (a full shadow rebuild) this is
/// the fast path meant for repeated interactive use.
fn index_incremental(path: &str, fmt: OutputFormat) -> Result<()> {
    let json = fmt.request_format().is_some();
    let project_root = canonicalize_path(path)?;
    let mut db = open_project_database(&project_root)?;

    // An incremental pass cannot migrate rows it does not revisit, so a stale
    // index needs the full rebuild it would otherwise get only if the user
    // happened to know to ask for one.
    if let Some(stale) = db.staleness()? {
        if !json {
            println!("Index is out of date ({stale}); rebuilding from scratch.");
        }
        drop(db);
        return index_command(path, fmt);
    }

    let config = IndexConfig {
        root: project_root.clone(),
        show_progress: !json,
        ..Default::default()
    };

    let stats = index_codebase(&mut db, &config)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&stats)?);
        return Ok(());
    }

    println!("\nIndex updated (incremental).");
    println!("  Files indexed: {}", stats.files);
    println!("  Files skipped: {}", stats.skipped);
    println!("  Symbols found: {}", stats.nodes);
    println!("  Relationships: {}", stats.edges);
    println!("  Refs resolved: {}", stats.resolved_refs);
    if stats.errors > 0 {
        println!("  Errors: {}", stats.errors);
    }
    symgraph::cli::print_index_gaps(&stats);
    print_unsupported_types(&stats.unsupported_types);
    Ok(())
}

/// Re-index whenever the source tree changes, until the process is interrupted.
///
/// This is deliberately dependency-free: rather than hook OS file-system
/// events, it polls a cheap signature (source-file count + newest mtime) every
/// `interval` seconds and runs an incremental index when the signature moves.
/// That keeps the lean CLI build from pulling in a file-watcher crate while
/// still giving fresh queries between edits.
fn watch_command(path: &str, interval: u64, fmt: OutputFormat) -> Result<()> {
    let project_root = canonicalize_path(path)?;

    // Prime the index once so the first query after `watch` starts is current.
    eprintln!("watch: indexing {} ...", project_root);
    index_incremental(&project_root, fmt)?;

    let mut last = scan_signature(&project_root);
    eprintln!(
        "watch: watching {} for changes (every {}s). Press Ctrl-C to stop.",
        project_root, interval
    );

    loop {
        std::thread::sleep(Duration::from_secs(interval));
        let current = scan_signature(&project_root);
        if current != last {
            last = current;
            eprintln!("watch: change detected, re-indexing ...");
            if let Err(err) = index_incremental(&project_root, fmt) {
                eprintln!("watch: index error: {err:#}");
            }
        }
    }
}

/// A cheap change-detection signature over indexable source files: the number
/// of files and the newest modification time (in whole seconds). Any add,
/// remove, or edit moves at least one of the two.
fn scan_signature(root: &str) -> (usize, i64) {
    let defaults = IndexConfig::default();
    let mut count = 0usize;
    let mut newest = 0i64;

    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .build();

    for entry in walker.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if p.components().any(|c| {
            defaults
                .exclude_dirs
                .iter()
                .any(|d| c.as_os_str() == d.as_str())
        }) {
            continue;
        }
        // Extensionless files too: any may be a script the index found by
        // its `#!` line, and a change to one that isn't costs a no-op pass.
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !ext.is_empty() && !defaults.extensions.iter().any(|e| e == ext) {
            continue;
        }
        count += 1;
        if let Some(secs) = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
        {
            newest = newest.max(secs);
        }
    }

    (count, newest)
}

// ---------------------------------------------------------------------------
// Help / version
// ---------------------------------------------------------------------------

fn print_version() {
    println!("{BIN} {}", symgraph::build_version());
}

fn print_usage() {
    println!(
        "{BIN}: Semantic code intelligence — CLI and MCP server\n\n\
         USAGE:\n    {BIN} <COMMAND> [ARGUMENTS] [OPTIONS]\n\n\
         Build the index once with `{BIN} index`, then query it with the\n\
         commands below. `index` updates incrementally; `reindex` rebuilds from\n\
         scratch; `watch` keeps the index fresh as you edit."
    );
    for group in GROUPS {
        // A group can be empty — SERVER is, in a build without the server
        // feature — and an empty heading helps nobody.
        if group.commands.is_empty() {
            continue;
        }
        println!("\n{}:", group.title);
        for c in group.commands {
            let left = if c.args.is_empty() {
                c.name.to_string()
            } else {
                format!("{} {}", c.name, c.args)
            };
            println!("    {left:<40} {}", c.help);
        }
    }
    println!(
        "\nGLOBAL OPTIONS:\n\
         \x20   --format <text|json>    Output format (default: text) — supported by every command\n\
         \x20   --db <PATH>             Use an explicit index database file\n\n\
         SYMBOL OPTIONS (symbol commands):\n\
         \x20   --file <PATH>           Disambiguate: use the definition in this file\n\
         \x20   --qualified-name <QN>   Disambiguate: use the definition with this qualified name\n\
         \x20   --limit <N>             Max results to return (max 1000)\n\
         \x20   --offset <N>            Skip N results — page through a truncated list\n\n\
         ENVIRONMENT:\n\
         \x20   SYMGRAPH_ROOT           Project root directory (default: cwd)\n\
         \x20   SYMGRAPH_DB             Explicit index database path\n\
         \x20   SYMGRAPH_STORAGE        Index location strategy: git | cache | local\n\
         \x20   SYMGRAPH_AUTO_INDEX     0: the server neither indexes a root on first use nor refreshes it per query\n\n\
         EXAMPLES:\n\
         \x20   {BIN} index                       # incremental index of the current project\n\
         \x20   {BIN} reindex ~/projects/myapp    # full rebuild of a specific project\n\
         \x20   {BIN} watch --interval 5          # re-index on change every 5s\n\
         \x20   {BIN} search authenticate         # find symbols named like \"authenticate\"\n\
         \x20   {BIN} context \"fix the login bug\" # gather context for a task\n\
         \x20   {BIN} coupling-score --limit 20   # architectural coupling hotspots\n\
         \x20   {BIN} callers new --file src/db/mod.rs  # pick one of several `new`s\n\
         \x20   {BIN} callers handle --limit 50 --offset 50  # second page of callers\n\n\
         NOTE:\n\
         \x20   Query commands need an existing index — run `{BIN} index` first,\n\
         \x20   and re-run it (or use `watch`) after code changes to refresh.\n\
         \x20   Results say when they are truncated or when a name was ambiguous —\n\
         \x20   narrow with --file/--qualified-name, or page with --limit/--offset.\n"
    );
}

// ---------------------------------------------------------------------------
// Shell completions
// ---------------------------------------------------------------------------

fn print_completions(shell: &str) -> Result<()> {
    let names = all_command_names().join(" ");
    match shell {
        "bash" => print!("{}", bash_completions(&names)),
        "zsh" => print!("{}", zsh_completions()),
        "fish" => print!("{}", fish_completions()),
        other => {
            eprintln!("Unsupported shell: {other} (expected: bash | zsh | fish)");
            exit(2);
        }
    }
    Ok(())
}

fn bash_completions(names: &str) -> String {
    format!(
        "# bash completion for {BIN}. Install: {BIN} completions bash > \
         /usr/local/etc/bash_completion.d/{BIN}\n\
         _{ident}() {{\n\
         \x20   local cur cmds\n\
         \x20   cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n\
         \x20   cmds=\"{names}\"\n\
         \x20   if [ \"$COMP_CWORD\" -eq 1 ]; then\n\
         \x20       COMPREPLY=( $(compgen -W \"$cmds\" -- \"$cur\") )\n\
         \x20   else\n\
         \x20       COMPREPLY=( $(compgen -f -- \"$cur\") )\n\
         \x20   fi\n\
         }}\n\
         complete -F _{ident} {BIN}\n",
        ident = "symgraph",
    )
}

fn zsh_completions() -> String {
    let mut lines = String::new();
    for group in GROUPS {
        for c in group.commands {
            // Escape single quotes and colons for the zsh describe format.
            let desc = c.help.replace('\'', "'\\''").replace(':', "\\:");
            lines.push_str(&format!("        '{}:{}'\n", c.name, desc));
        }
    }
    format!(
        "#compdef {BIN}\n\
         # zsh completion for {BIN}. Install: place this file on your $fpath as _{BIN}\n\
         _{ident}() {{\n\
         \x20   local -a commands\n\
         \x20   commands=(\n{lines}    )\n\
         \x20   if (( CURRENT == 2 )); then\n\
         \x20       _describe '{BIN} command' commands\n\
         \x20   else\n\
         \x20       _files\n\
         \x20   fi\n\
         }}\n\
         _{ident} \"$@\"\n",
        ident = "symgraph",
    )
}

fn fish_completions() -> String {
    let mut out = format!("# fish completion for {BIN}\n");
    for group in GROUPS {
        for c in group.commands {
            let desc = c.help.replace('\'', "\\'");
            out.push_str(&format!(
                "complete -c {BIN} -n '__fish_use_subcommand' -f -a '{}' -d '{}'\n",
                c.name, desc
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Man page (roff)
// ---------------------------------------------------------------------------

fn print_man_page() {
    let version = env!("CARGO_PKG_VERSION");
    let mut out = String::new();
    out.push_str(&format!(
        ".TH SYMGRAPH 1 \"\" \"symgraph {version}\" \"User Commands\"\n"
    ));
    out.push_str(".SH NAME\n");
    out.push_str(&format!(
        "{BIN} \\- semantic code intelligence: CLI and MCP server\n"
    ));
    out.push_str(".SH SYNOPSIS\n");
    out.push_str(&format!(
        ".B {BIN}\n.RI [ COMMAND ] \" \" [ ARGUMENTS ] \" \" [ OPTIONS ]\n"
    ));
    out.push_str(".SH DESCRIPTION\n");
    out.push_str(
        "symgraph builds a searchable knowledge graph of a codebase using tree-sitter \
         and answers structural queries about it \\(em callers, callees, impact, coupling, \
         and more. It is the CLI-only build of symgraph and does not include the MCP server.\n",
    );
    out.push_str(".SH COMMANDS\n");
    for group in GROUPS {
        out.push_str(&format!(".SS {}\n", group.title));
        for c in group.commands {
            let head = if c.args.is_empty() {
                c.name.to_string()
            } else {
                format!("{} {}", c.name, c.args)
            };
            out.push_str(&format!(".TP\n.B {}\n{}\n", head, c.help));
        }
    }
    out.push_str(".SH OPTIONS\n");
    out.push_str(".TP\n.B \\-\\-format <text|json>\nOutput format (default: text).\n");
    out.push_str(".TP\n.B \\-\\-db <PATH>\nUse an explicit index database file.\n");
    out.push_str(".SH ENVIRONMENT\n");
    out.push_str(".TP\n.B SYMGRAPH_ROOT\nProject root directory (default: current directory).\n");
    out.push_str(".TP\n.B SYMGRAPH_DB\nExplicit index database path.\n");
    out.push_str(".TP\n.B SYMGRAPH_STORAGE\nIndex location strategy: git | cache | local.\n");
    out.push_str(
        ".TP\n.B SYMGRAPH_AUTO_INDEX\n0: the server neither indexes a root on first use nor refreshes it per query.\n",
    );
    out.push_str(".SH EXAMPLES\n");
    out.push_str(&format!(
        ".TP\n.B {BIN} index\nIncrementally index the current project.\n"
    ));
    out.push_str(&format!(".TP\n.B {BIN} watch\nRe-index on every change.\n"));
    out.push_str(&format!(
        ".TP\n.B {BIN} coupling-score --limit 20\nShow architectural coupling hotspots.\n"
    ));
    out.push_str(".SH SEE ALSO\n");
    out.push_str(".BR symgraph (1)\n");

    // Write straight to stdout so `... man > symgraph.1` works.
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = lock.write_all(out.as_bytes());
}
