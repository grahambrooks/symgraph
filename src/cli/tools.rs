//! CLI subcommands that mirror the MCP tools.
//!
//! Each command builds the same request struct the MCP server uses and calls
//! the same `mcp::handlers::*` function, so CLI output is identical to the
//! server's. `--format json` is routed through each request's `format` field;
//! `blame`, `churn`, and `diff-impact` are markdown-only for now.

use anyhow::{Result, bail};

use crate::db::Database;
use crate::mcp::handlers;
use crate::mcp::{
    BlameRequest, ChurnRequest, ContextRequest, DefinitionRequest, DiffImpactRequest,
    DispatchSitesRequest, FileRequest, GodStructRequest, GrepRequest, ImpactRequest,
    ModuleGraphRequest, PathRequest, ReindexRequest, SearchRequest, SymbolRequest, UnusedRequest,
};

use super::commands::OutputFormat;
use super::db_utils::{canonicalize_path, resolve_db};

/// Open the project's existing index read-only, erroring if it isn't built yet.
fn query_context(path: &str) -> Result<(String, Database)> {
    let project_root = canonicalize_path(path)?;
    let resolved = resolve_db(&project_root)?;
    if !resolved.path.exists() {
        bail!(
            "No index found at {} [{}]. Run 'symgraph index' first.",
            resolved.path.display(),
            resolved.label
        );
    }
    let db = Database::open(&resolved.path)?;
    // Warn on stderr so `--format json` on stdout stays machine-readable.
    if let Some(stale) = db.staleness()? {
        eprintln!("warning: index is out of date ({stale}); run `symgraph reindex`.");
    }
    Ok((project_root, db))
}

/// Print a handler's result; map its `Err(String)` to an anyhow error.
fn emit(result: Result<String, String>) -> Result<()> {
    match result {
        Ok(text) => {
            println!("{text}");
            Ok(())
        }
        Err(e) => bail!(e),
    }
}

/// A symbol argument plus the shared disambiguation and paging flags.
///
/// Both binaries hand-roll their argument parsing, so this lives here rather
/// than in either of them: one definition of what `--file`, `--qualified-name`,
/// `--limit` and `--offset` mean, and no way for the two front-ends to drift.
#[derive(Debug, Default, Clone)]
pub struct SymbolQuery {
    pub symbol: String,
    pub file: Option<String>,
    pub qualified_name: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

impl SymbolQuery {
    /// Read the shared flags out of a raw argument list.
    pub fn from_args(symbol: &str, args: &[String]) -> Self {
        fn value(args: &[String], name: &str) -> Option<String> {
            args.iter()
                .position(|a| a == name)
                .and_then(|i| args.get(i + 1))
                .cloned()
        }
        SymbolQuery {
            symbol: symbol.to_string(),
            file: value(args, "--file"),
            qualified_name: value(args, "--qualified-name"),
            limit: value(args, "--limit").and_then(|s| s.parse().ok()),
            offset: value(args, "--offset").and_then(|s| s.parse().ok()),
        }
    }

    /// A bare symbol with no narrowing or paging — for callers that have
    /// nothing else to pass.
    pub fn plain(symbol: &str) -> Self {
        SymbolQuery {
            symbol: symbol.to_string(),
            ..Default::default()
        }
    }
}

fn symbol_req(q: &SymbolQuery, fmt: OutputFormat) -> SymbolRequest {
    SymbolRequest {
        symbol: q.symbol.clone(),
        file: q.file.clone(),
        qualified_name: q.qualified_name.clone(),
        limit: q.limit,
        offset: q.offset,
        format: fmt.request_format(),
        root: None,
    }
}

/// A churn flag present on the command line means "use churn"; absence leaves
/// the choice to the handler's own default (e.g. coupling-score defaults on).
fn churn_opt(flag: bool) -> Option<bool> {
    flag_opt(flag)
}

/// Same rule for any opt-in flag: present means `Some(true)`, absent means
/// "unset", so the handler's documented default is what applies rather than
/// the CLI asserting `false` on its behalf.
fn flag_opt(flag: bool) -> Option<bool> {
    if flag { Some(true) } else { None }
}

// `search`, `context` and `status` had their own CLI implementations, which
// drifted from the MCP handlers three separate times during the review work:
// a fix applied to a handler did not reach the command a user actually runs.
// They now call the same functions as the server, which is the guarantee
// `docs/cli-mcp-parity.md` claims and did not have.

/// Find symbols whose name (or, with `semantic`, whose identifier tokens and
/// docstring) matches the query.
pub fn search(
    path: &str,
    query: &str,
    semantic: bool,
    limit: Option<u32>,
    fmt: OutputFormat,
) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::search::handle_search(
        &db,
        &SearchRequest {
            query: query.to_string(),
            semantic: if semantic { Some(true) } else { None },
            limit,
            format: fmt.request_format(),
            root: None,
        },
    ))
}

pub fn context(path: &str, task: &str, limit: Option<u32>, fmt: OutputFormat) -> Result<()> {
    let (root, db) = query_context(path)?;
    emit(handlers::context::handle_context(
        &db,
        &root,
        &ContextRequest {
            task: task.to_string(),
            limit,
            format: fmt.request_format(),
            root: None,
        },
    ))
}

pub fn status(path: &str, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::status::handle_status(&db, fmt.request_format()))
}

// --- symbol relationships ---

pub fn callers(path: &str, q: &SymbolQuery, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::graph::handle_callers(&db, &symbol_req(q, fmt)))
}

pub fn callees(path: &str, q: &SymbolQuery, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::graph::handle_callees(&db, &symbol_req(q, fmt)))
}

pub fn node(path: &str, q: &SymbolQuery, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::symbol::handle_node(&db, &symbol_req(q, fmt)))
}

pub fn references(path: &str, q: &SymbolQuery, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::symbol::handle_references(
        &db,
        &symbol_req(q, fmt),
    ))
}

pub fn hierarchy(path: &str, q: &SymbolQuery, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::hierarchy::handle_hierarchy(
        &db,
        &symbol_req(q, fmt),
    ))
}

pub fn implementations(path: &str, q: &SymbolQuery, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::implementations::handle_implementations(
        &db,
        &symbol_req(q, fmt),
    ))
}

pub fn unused(
    path: &str,
    limit: Option<u32>,
    offset: Option<u32>,
    ignore_test_callers: bool,
    fmt: OutputFormat,
) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::unused::handle_unused(
        &db,
        &UnusedRequest {
            limit,
            offset,
            ignore_test_callers: flag_opt(ignore_test_callers),
            format: fmt.request_format(),
            root: None,
        },
    ))
}

pub fn file(path: &str, file_path: &str, members: bool, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::file::handle_file(
        &db,
        &FileRequest {
            path: file_path.to_string(),
            members: Some(members),
            format: fmt.request_format(),
            root: None,
        },
    ))
}

pub fn grep(path: &str, req: GrepRequest, fmt: OutputFormat) -> Result<()> {
    let (root, db) = query_context(path)?;
    emit(handlers::grep::handle_grep(
        &db,
        &root,
        &GrepRequest {
            format: fmt.request_format(),
            ..req
        },
    ))
}

pub fn path_between(path: &str, from: &str, to: &str, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::path::handle_path(
        &db,
        &PathRequest {
            from: from.to_string(),
            to: to.to_string(),
            format: fmt.request_format(),
            root: None,
        },
    ))
}

pub fn definition(
    path: &str,
    q: &SymbolQuery,
    context_lines: Option<u32>,
    fmt: OutputFormat,
) -> Result<()> {
    let (root, db) = query_context(path)?;
    emit(handlers::symbol::handle_definition(
        &db,
        &root,
        &DefinitionRequest {
            symbol: q.symbol.clone(),
            file: q.file.clone(),
            qualified_name: q.qualified_name.clone(),
            context_lines,
            format: fmt.request_format(),
            root: None,
        },
    ))
}

// --- impact / change analysis ---

pub fn impact(
    path: &str,
    q: &SymbolQuery,
    fmt: OutputFormat,
    churn: bool,
    days: Option<u32>,
) -> Result<()> {
    let (root, db) = query_context(path)?;
    let req = ImpactRequest {
        symbol: q.symbol.clone(),
        file: q.file.clone(),
        qualified_name: q.qualified_name.clone(),
        churn: churn_opt(churn),
        days,
        format: fmt.request_format(),
        root: None,
    };
    emit(handlers::graph::handle_impact(&db, &root, &req))
}

pub fn diff_impact(
    path: &str,
    file_path: Option<String>,
    start_line: Option<u32>,
    end_line: Option<u32>,
    git_ref: Option<String>,
    fmt: OutputFormat,
) -> Result<()> {
    let (root, db) = query_context(path)?;
    emit(handlers::diff_impact::handle_diff_impact(
        &db,
        &root,
        &DiffImpactRequest {
            file_path,
            start_line,
            end_line,
            git_ref,
            format: fmt.request_format(),
            root: None,
        },
    ))
}

/// Re-index specific files, the targeted mode of the `symgraph-reindex` tool.
/// A full rebuild is `symgraph reindex [PATH]`, which runs in the foreground
/// with a progress bar rather than in the background.
pub fn reindex_files(path: &str, files: Vec<String>, fmt: OutputFormat) -> Result<()> {
    let project_root = canonicalize_path(path)?;
    let mut db = crate::cli::open_project_database(&project_root)?;
    emit(handlers::reindex::handle_reindex(
        &mut db,
        &project_root,
        &ReindexRequest {
            files: Some(files),
            format: fmt.request_format(),
            root: None,
        },
    ))
}

// --- git history ---

pub fn blame(path: &str, q: &SymbolQuery, fmt: OutputFormat) -> Result<()> {
    let (root, db) = query_context(path)?;
    emit(handlers::blame::handle_blame(
        &db,
        &root,
        &BlameRequest {
            symbol: q.symbol.clone(),
            file: q.file.clone(),
            qualified_name: q.qualified_name.clone(),
            format: fmt.request_format(),
            root: None,
        },
    ))
}

pub fn churn(
    path: &str,
    path_filter: Option<String>,
    days: Option<u32>,
    limit: Option<u32>,
    fmt: OutputFormat,
) -> Result<()> {
    // Churn reads git history, not the index, so no index is required.
    let project_root = canonicalize_path(path)?;
    emit(handlers::churn::handle_churn(
        &project_root,
        &ChurnRequest {
            path: path_filter,
            days,
            limit,
            format: fmt.request_format(),
            root: None,
        },
    ))
}

// --- coupling & architecture ---

pub fn module_graph(
    path: &str,
    granularity: Option<String>,
    churn: bool,
    days: Option<u32>,
    include_tests: bool,
    limit: Option<u32>,
    fmt: OutputFormat,
) -> Result<()> {
    let (root, db) = query_context(path)?;
    let req = ModuleGraphRequest {
        granularity,
        churn: churn_opt(churn),
        days,
        include_tests: flag_opt(include_tests),
        format: fmt.request_format(),
        root: None,
        limit,
    };
    emit(handlers::module_graph::handle_module_graph(
        &db, &root, &req,
    ))
}

pub fn coupling_score(
    path: &str,
    granularity: Option<String>,
    churn: bool,
    days: Option<u32>,
    include_tests: bool,
    limit: Option<u32>,
    fmt: OutputFormat,
) -> Result<()> {
    let (root, db) = query_context(path)?;
    let req = ModuleGraphRequest {
        granularity,
        churn: churn_opt(churn),
        days,
        include_tests: flag_opt(include_tests),
        format: fmt.request_format(),
        root: None,
        limit,
    };
    emit(handlers::module_graph::handle_coupling_score(
        &db, &root, &req,
    ))
}

pub fn god_struct(
    path: &str,
    churn: bool,
    days: Option<u32>,
    include_tests: bool,
    limit: Option<u32>,
    fmt: OutputFormat,
) -> Result<()> {
    let (root, db) = query_context(path)?;
    let req = GodStructRequest {
        churn: churn_opt(churn),
        days,
        include_tests: flag_opt(include_tests),
        format: fmt.request_format(),
        root: None,
        limit,
    };
    emit(handlers::god_struct::handle_god_struct(&db, &root, &req))
}

pub fn dispatch_sites(path: &str, symbol: &str, fmt: OutputFormat) -> Result<()> {
    let (_root, db) = query_context(path)?;
    emit(handlers::dispatch_sites::handle_dispatch_sites(
        &db,
        &DispatchSitesRequest {
            symbol: symbol.to_string(),
            format: fmt.request_format(),
            root: None,
        },
    ))
}
