//! MCP (Model Context Protocol) server implementation
//!
//! Exposes the code graph functionality as MCP tools:
//! - symgraph-context: Build task-specific code context
//! - symgraph-search: Find symbols by name
//! - symgraph-callers: Find all callers of a symbol
//! - symgraph-callees: Find all callees of a symbol
//! - symgraph-impact: Analyze change impact
//! - symgraph-node: Get detailed symbol information
//! - symgraph-status: Get index statistics
//! - symgraph-definition: Get source code of a symbol
//! - symgraph-file: List all symbols in a file
//! - symgraph-grep: Text search, hits grouped by the declaration holding them
//! - symgraph-references: Find all references to a symbol
//! - symgraph-reindex: Trigger incremental reindexing
//! - symgraph-hierarchy: Get class/module hierarchy
//! - symgraph-path: Find call paths between symbols
//! - symgraph-unused: Find unused/dead code
//! - symgraph-implementations: Find implementations of interfaces/traits
//! - symgraph-diff-impact: Analyze impact of code changes
//! - symgraph-blame: Git blame a symbol's definition
//! - symgraph-churn: File change frequency (volatility)
//! - symgraph-module-graph: Dependency graph folded to a file/dir/module boundary
//! - symgraph-coupling-score: Rank coupling on strength × distance × volatility
//! - symgraph-god-struct: Rank structs by architectural debt
//! - symgraph-dispatch-sites: Find where an enum is matched (control coupling)

/// Tool handlers, shared by the MCP server and the CLI (`cli::tools`).
pub mod handlers;
/// One index per repository root, chosen per call.
#[cfg(feature = "server")]
pub mod roots;
mod types;

pub use types::*;

// Everything below is the MCP server itself (the `rmcp`-driven handler and its
// `Sync` database wrapper). It is gated behind the `server` feature so CLI-only
// builds — which use `handlers`/`types` directly — need not link rmcp/tokio.
#[cfg(feature = "server")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "server")]
use std::sync::{Arc, Mutex};

#[cfg(feature = "server")]
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};

#[cfg(feature = "server")]
use crate::db::Database;

/// The shared database handle used by every session of a running server.
///
/// A `Mutex` rather than an `RwLock`, which lets the `unsafe impl Sync` this
/// previously needed go away entirely. `rusqlite::Connection` is `Send` but
/// `!Sync`, because it keeps a `RefCell` statement cache; an `RwLock` hands
/// out `&Database` to several readers at once, and two of them calling
/// `prepare_cached` is a data race on that `RefCell` — undefined behaviour,
/// not merely a panic. The old comment credited SQLite's serialized mode for
/// safety, but that protects the C library, not the Rust-side cache.
///
/// `Mutex<Database>` is `Sync` on its own terms because `Database: Send`, and
/// nothing is lost: SQLite serializes access anyway. Real reader parallelism
/// needs a connection pool (e.g. `r2d2_sqlite`), which is a separate change.
#[cfg(feature = "server")]
pub type SharedDatabase = Arc<Mutex<Database>>;

/// MCP server handler for symgraph
#[cfg(feature = "server")]
#[derive(Clone)]
pub struct SymgraphHandler {
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
    /// The indexes this server answers from, one per root, shared by every
    /// session of an HTTP server.
    roots: Arc<roots::Roots>,
}

#[cfg(feature = "server")]
#[tool_router]
impl SymgraphHandler {
    pub fn new(db: Database, project_root: String) -> Self {
        Self::new_shared(Arc::new(roots::Roots::new(
            project_root,
            Arc::new(Mutex::new(db)),
            Arc::new(AtomicBool::new(false)),
        )))
    }

    /// Create a handler over roots shared with other sessions.
    ///
    /// The HTTP transport builds a fresh handler per session over the *same*
    /// roots, so every session sees the same indexes and the same reindex
    /// guards: a per-session guard would let each session start its own
    /// rebuild and pile up on the write lock.
    pub fn new_shared(roots: Arc<roots::Roots>) -> Self {
        Self {
            tool_router: Self::tool_router(),
            roots,
        }
    }

    /// Run a database-backed handler on the blocking pool.
    ///
    /// Every handler does synchronous SQLite work, and some of it — a coupling
    /// score over a large repo, a `git blame` on a slow filesystem — takes
    /// seconds. Running that directly in an async fn blocks a tokio worker
    /// thread, and over HTTP that stalls every other session too. The
    /// `spawn_blocking` pool exists for exactly this.
    ///
    /// The lock is taken *inside* the closure so it is acquired and released
    /// on the blocking thread, never held across an await point.
    async fn blocking_db<F>(&self, root: Option<String>, f: F) -> Result<String, String>
    where
        F: FnOnce(&Database, &str) -> Result<String, String> + Send + 'static,
    {
        self.blocking_entry(root, move |entry, db| f(db, &entry.root))
            .await
    }

    /// As [`Self::blocking_db`], with the root's whole entry (its reindex
    /// guard and first-use note) as well as its database. The root is
    /// resolved, and indexed on first use, on the blocking pool too.
    async fn blocking_entry<F>(&self, root: Option<String>, f: F) -> Result<String, String>
    where
        F: FnOnce(&roots::RootIndex, &Database) -> Result<String, String> + Send + 'static,
    {
        let roots = Arc::clone(&self.roots);
        tokio::task::spawn_blocking(move || {
            let entry = roots.open(root.as_deref())?;
            let guard = entry
                .db
                .lock()
                .map_err(|e| format!("database lock poisoned: {}", e))?;
            f(&entry, &guard)
        })
        .await
        .map_err(|e| format!("tool task failed: {}", e))?
    }

    /// Run work that needs no database access on the blocking pool.
    async fn blocking<F>(f: F) -> Result<String, String>
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        tokio::task::spawn_blocking(f)
            .await
            .map_err(|e| format!("tool task failed: {}", e))?
    }

    /// Build focused context for a specific task
    #[tool(
        name = "symgraph-context",
        description = "Build focused code context for a specific task. Returns entry points, related symbols, and code snippets."
    )]
    async fn symgraph_context(
        &self,
        Parameters(req): Parameters<ContextRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::context::handle_context(db, project_root, &req)
        })
        .await
    }

    /// Quick symbol search by name
    #[tool(
        name = "symgraph-search",
        description = "Quick symbol search by name. Returns locations only (no code)."
    )]
    async fn symgraph_search(
        &self,
        Parameters(req): Parameters<SearchRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::search::handle_search(db, &req)
        })
        .await
    }

    /// Find all callers of a symbol
    #[tool(
        name = "symgraph-callers",
        description = "Find all functions/methods that call a specific symbol."
    )]
    async fn symgraph_callers(
        &self,
        Parameters(req): Parameters<SymbolRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::graph::handle_callers(db, &req)
        })
        .await
    }

    /// Find all callees of a symbol
    #[tool(
        name = "symgraph-callees",
        description = "Find all functions/methods that a specific symbol calls."
    )]
    async fn symgraph_callees(
        &self,
        Parameters(req): Parameters<SymbolRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::graph::handle_callees(db, &req)
        })
        .await
    }

    /// Analyze the impact of changing a symbol
    #[tool(
        name = "symgraph-impact",
        description = "Analyze the impact of changing a symbol. Breaks inbound coupling down by edge kind (method-call/contract, field-read/model, field-write/intrusive), counts inbound modules, and (with churn=true) annotates volatility. Supports format='json'."
    )]
    async fn symgraph_impact(
        &self,
        Parameters(req): Parameters<ImpactRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::graph::handle_impact(db, project_root, &req)
        })
        .await
    }

    /// Get the full source code definition of a symbol
    #[tool(
        name = "symgraph-definition",
        description = "Get the full source code of a symbol: the definition as written, with its doc comments and attributes, under a one-line header giving its file and line span. Pass context_lines for surrounding lines."
    )]
    async fn symgraph_definition(
        &self,
        Parameters(req): Parameters<DefinitionRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::symbol::handle_definition(db, project_root, &req)
        })
        .await
    }

    /// Text search grouped by the declaration holding each hit
    #[tool(
        name = "symgraph-grep",
        description = "Search indexed files for a pattern (regex, or literal) and get each hit grouped under the declaration holding it — kind, name and line span (context lines on request). Use instead of grep -n followed by sed -n: the span says what to read next. Narrow with path (file or directory) or symbol (search one definition)."
    )]
    async fn symgraph_grep(
        &self,
        Parameters(req): Parameters<GrepRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::grep::handle_grep(db, project_root, &req)
        })
        .await
    }

    /// List all symbols in a specific file
    #[tool(
        name = "symgraph-file",
        description = "List all symbols defined in a specific file. Returns functions, classes, methods, etc."
    )]
    async fn symgraph_file(
        &self,
        Parameters(req): Parameters<FileRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::file::handle_file(db, &req)
        })
        .await
    }

    /// Find all references to a symbol
    #[tool(
        name = "symgraph-references",
        description = "Find all references to a symbol including calls, imports, type usages, and other relationships."
    )]
    async fn symgraph_references(
        &self,
        Parameters(req): Parameters<SymbolRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::symbol::handle_references(db, &req)
        })
        .await
    }

    /// Trigger background reindexing (runs in background, returns immediately)
    #[tool(
        name = "symgraph-reindex",
        description = "Trigger reindexing of the codebase. When files are provided, only those files are updated in place; otherwise a full shadow rebuild runs in the background."
    )]
    fn symgraph_reindex(
        &self,
        Parameters(req): Parameters<ReindexRequest>,
    ) -> Result<String, String> {
        // Resolving and opening touch only the filesystem; the rebuild
        // itself runs in the background. No first-use pass: this is one.
        let entry = self.roots.entry(req.root.as_deref())?;
        // If a reindex of this root is already running, refuse another.
        if entry
            .is_reindexing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Ok("Reindex already in progress. Use symgraph-status to check.".to_string());
        }

        let db = Arc::clone(&entry.db);
        let project_root = entry.root.clone();
        let is_reindexing = Arc::clone(&entry.is_reindexing);

        let file_count_hint = req.files.as_ref().map(|f| f.len());

        tokio::task::spawn_blocking(move || {
            let result = match db.lock() {
                Ok(mut guard) => {
                    match handlers::reindex::handle_reindex(&mut guard, &project_root, &req) {
                        Ok(output) => output,
                        Err(e) => format!("Error: {}", e),
                    }
                }
                Err(e) => format!("Error acquiring write lock: {}", e),
            };
            is_reindexing.store(false, Ordering::SeqCst);
            tracing::info!("Background reindex finished: {}", result);
        });

        Ok(match file_count_hint {
            Some(n) => format!(
                "Reindexing {} file(s) in background. Use symgraph-status to check progress.",
                n
            ),
            None => {
                "Rebuilding the full index in background. Use symgraph-status to check progress."
                    .to_string()
            }
        })
    }

    /// Get detailed information about a symbol
    #[tool(
        name = "symgraph-node",
        description = "Get detailed information about a specific code symbol."
    )]
    async fn symgraph_node(
        &self,
        Parameters(req): Parameters<SymbolRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::symbol::handle_node(db, &req)
        })
        .await
    }

    /// Get index statistics
    #[tool(
        name = "symgraph-status",
        description = "Get the status of the symgraph index. Shows statistics about indexed files, symbols, and relationships."
    )]
    async fn symgraph_status(
        &self,
        Parameters(req): Parameters<FormatRequest>,
    ) -> Result<String, String> {
        let json = crate::mcp::types::wants_json(&req.format);
        self.blocking_entry(req.root.clone(), move |entry, db| {
            let mut output = handlers::status::handle_status(db, req.format.clone())?;
            // The root, first-use and in-progress notes are a markdown
            // affordance; the JSON result has its own shape and must stay
            // parseable.
            if !json {
                output.push_str(&format!("\n**Root:** {}\n", entry.root));
                if let Some(note) = entry.prepared() {
                    output.push_str(&format!("**Index:** {note}\n"));
                }
                if entry.is_reindexing.load(Ordering::SeqCst) {
                    output.push_str("**Reindex:** In progress\n");
                }
            }
            Ok(output)
        })
        .await
    }

    /// Get class/module hierarchy
    #[tool(
        name = "symgraph-hierarchy",
        description = "Get the hierarchy of a symbol showing parent/child contains relationships (e.g., class contains methods)."
    )]
    async fn symgraph_hierarchy(
        &self,
        Parameters(req): Parameters<SymbolRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::hierarchy::handle_hierarchy(db, &req)
        })
        .await
    }

    /// Find call path between two symbols
    #[tool(
        name = "symgraph-path",
        description = "Find call paths from one symbol to another. Shows how function A reaches function B through intermediate calls."
    )]
    async fn symgraph_path(
        &self,
        Parameters(req): Parameters<PathRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::path::handle_path(db, &req)
        })
        .await
    }

    /// Find unused/dead code
    #[tool(
        name = "symgraph-unused",
        description = "Find unused symbols (functions, methods, classes) with no incoming references. Helps identify dead code."
    )]
    async fn symgraph_unused(
        &self,
        Parameters(req): Parameters<UnusedRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::unused::handle_unused(db, &req)
        })
        .await
    }

    /// Find implementations of an interface/trait
    #[tool(
        name = "symgraph-implementations",
        description = "Find all classes/structs that implement an interface or extend a trait/class."
    )]
    async fn symgraph_implementations(
        &self,
        Parameters(req): Parameters<SymbolRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::implementations::handle_implementations(db, &req)
        })
        .await
    }

    /// Analyze impact of code changes
    #[tool(
        name = "symgraph-diff-impact",
        description = "Analyze the impact of changing a specific region of code. Shows directly modified symbols and their callers."
    )]
    async fn symgraph_diff_impact(
        &self,
        Parameters(req): Parameters<DiffImpactRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::diff_impact::handle_diff_impact(db, project_root, &req)
        })
        .await
    }

    /// Git blame a symbol's definition lines
    #[tool(
        name = "symgraph-blame",
        description = "Run git blame over the lines of a symbol's definition. Shows who last changed each line and when."
    )]
    async fn symgraph_blame(
        &self,
        Parameters(req): Parameters<BlameRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::blame::handle_blame(db, project_root, &req)
        })
        .await
    }

    /// Git churn / change-frequency analysis
    #[tool(
        name = "symgraph-churn",
        description = "Show file change frequency (churn) over a recent window. Highlights hotspots most likely to harbor bugs."
    )]
    async fn symgraph_churn(
        &self,
        Parameters(req): Parameters<ChurnRequest>,
    ) -> Result<String, String> {
        let roots = Arc::clone(&self.roots);
        let root = req.root.clone();
        // No database access, but it still shells out to git — which is
        // exactly the kind of multi-second blocking call the reactor must not
        // be asked to wait on.
        Self::blocking(move || {
            let project_root = roots.resolve(root.as_deref())?;
            handlers::churn::handle_churn(&project_root, &req)
        })
        .await
    }

    /// Module dependency graph: fan-in/out and cycles at a chosen boundary
    #[tool(
        name = "symgraph-module-graph",
        description = "Aggregate the resolved graph to a file/dir/module boundary. Returns the dependency adjacency list with edge counts, fan-in/fan-out per node, and detected cycles (SCCs). Supports format='json'. Reindex after edits."
    )]
    async fn symgraph_module_graph(
        &self,
        Parameters(req): Parameters<ModuleGraphRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::module_graph::handle_module_graph(db, project_root, &req)
        })
        .await
    }

    /// Coupling score: strength × distance × volatility per module pair
    #[tool(
        name = "symgraph-coupling-score",
        description = "Rank module-pair coupling on strength (contract/model/intrusive) × distance × volatility (churn). Produces the hotspots table directly. Supports format='json'. Reindex after edits."
    )]
    async fn symgraph_coupling_score(
        &self,
        Parameters(req): Parameters<ModuleGraphRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::module_graph::handle_coupling_score(db, project_root, &req)
        })
        .await
    }

    /// God-struct / hub report: structs ranked by architectural debt
    #[tool(
        name = "symgraph-god-struct",
        description = "Rank structs/classes by pub-field count × inbound-reference count × churn — the 'where is the architectural debt' entry point. Supports format='json'."
    )]
    async fn symgraph_god_struct(
        &self,
        Parameters(req): Parameters<GodStructRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, project_root| {
            handlers::god_struct::handle_god_struct(db, project_root, &req)
        })
        .await
    }

    /// Dispatch sites: files that match/switch on an enum's members
    #[tool(
        name = "symgraph-dispatch-sites",
        description = "Find every file that dispatches on a member of the given enum (control coupling). Verifies completeness before a trait/strategy refactor. Supports format='json'."
    )]
    async fn symgraph_dispatch_sites(
        &self,
        Parameters(req): Parameters<DispatchSitesRequest>,
    ) -> Result<String, String> {
        self.blocking_db(req.root.clone(), move |db, _root| {
            handlers::dispatch_sites::handle_dispatch_sites(db, &req)
        })
        .await
    }
}

#[cfg(feature = "server")]
#[tool_handler]
impl ServerHandler for SymgraphHandler {
    /// The router's dispatch, inside one telemetry span per tool call
    /// (`crate::telemetry`): the tool's name and whether it succeeded,
    /// never its arguments. Inert when telemetry is off.
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        let mut span = crate::telemetry::mcp_span(&request.name);
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        let response = self.tool_router.call(tcc).await;
        if span.is_recording() {
            let failed = match &response {
                Ok(rmcp::model::CallToolResponse::Complete(result)) => {
                    result.is_error == Some(true)
                }
                Ok(_) => false,
                Err(_) => true,
            };
            span.set_bool("success", !failed);
            if failed {
                span.fail(if response.is_err() {
                    "protocol"
                } else {
                    "tool"
                });
            }
        }
        response
    }

    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        info.instructions = Some(
            "symgraph provides semantic code intelligence for exploring codebases. \
            Every tool takes an optional `root`: the repository to query, absolute or relative \
            to the server's root (e.g. \"emx\"); pass it whenever the session spans several \
            repositories or you are working outside the server's root. The first query against \
            a root indexes it, and every query picks up files changed, added or deleted since, \
            so no separate index step is needed; symgraph-status shows the root and what the \
            first pass did. \
            Use symgraph-context to build task-focused context, symgraph-search for quick lookups, \
            symgraph-callers/callees/impact for understanding code relationships, \
            symgraph-definition to view source code, symgraph-file to list symbols in a file, \
            symgraph-grep to search text with each hit placed in its declaration (instead of grep -n then sed -n), \
            symgraph-references for all usages of a symbol, symgraph-hierarchy for class/module structure, \
            symgraph-path to find call paths between functions, symgraph-unused to find dead code, \
            symgraph-implementations to find interface/trait implementations, \
            symgraph-diff-impact to analyze change impact, symgraph-blame and symgraph-churn for \
            git history/volatility, and symgraph-reindex to refresh after edits. \
            For coupling analysis: symgraph-module-graph aggregates dependencies to a file/dir/module \
            boundary with fan-in/out and cycles; symgraph-coupling-score ranks hotspots on \
            strength × distance × volatility; symgraph-god-struct surfaces architectural debt; and \
            symgraph-dispatch-sites finds where an enum is matched. Coupling tools rely on field/import/ \
            dispatch edges, so run symgraph-reindex after code changes."
                .into(),
        );
        info
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;

    fn in_memory_roots() -> Arc<roots::Roots> {
        Arc::new(roots::Roots::new(
            ".".to_string(),
            Arc::new(Mutex::new(Database::in_memory().unwrap())),
            Arc::new(AtomicBool::new(false)),
        ))
    }

    /// The HTTP transport builds one handler per session over shared roots.
    /// If each got its own `is_reindexing`, the "already in progress" guard
    /// would be invisible to every other session and two clients could kick
    /// off concurrent full rebuilds.
    #[test]
    fn shared_handlers_share_the_reindex_guard() {
        let roots = in_memory_roots();
        let session_a = SymgraphHandler::new_shared(roots.clone());
        let session_b = SymgraphHandler::new_shared(roots.clone());

        let a = session_a.roots.entry(None).unwrap();
        let b = session_b.roots.entry(None).unwrap();
        assert!(Arc::ptr_eq(&a.is_reindexing, &b.is_reindexing));

        a.is_reindexing.store(true, Ordering::SeqCst);
        assert!(
            b.is_reindexing.load(Ordering::SeqCst),
            "a reindex started in one session must be visible to the others"
        );
    }

    /// A handler that owns its database is the only user of it, so it owns the
    /// guard too.
    #[test]
    fn owned_handler_gets_its_own_guard() {
        let handler = SymgraphHandler::new(Database::in_memory().unwrap(), ".".to_string());
        let entry = handler.roots.entry(None).unwrap();
        assert!(!entry.is_reindexing.load(Ordering::SeqCst));
    }

    /// A failing tool must reach the client as an MCP error, not as a
    /// successful result whose text happens to begin "Error:". rmcp turns the
    /// `Err` arm into a result with `is_error` set; the `Ok` arm must not.
    #[test]
    fn tool_failure_becomes_an_mcp_error_result() {
        use rmcp::handler::server::tool::IntoCallToolResult;
        use rmcp::model::{CallToolResponse, CallToolResult};

        // Since rmcp 3 a tool call can also yield an input-required or task
        // response; a plain `Result` must always complete.
        fn completed(response: CallToolResponse) -> CallToolResult {
            match response {
                CallToolResponse::Complete(result) => result,
                other => panic!("expected a completed tool result, got {other:?}"),
            }
        }

        let ok = completed(
            Ok::<String, String>("fine".to_string())
                .into_call_tool_result()
                .unwrap(),
        );
        assert_ne!(ok.is_error, Some(true));

        let err = completed(
            Err::<String, String>("boom".to_string())
                .into_call_tool_result()
                .unwrap(),
        );
        assert_eq!(
            err.is_error,
            Some(true),
            "a failed tool call must be flagged so clients can tell it apart from output"
        );
    }

    /// The definition tool rejects a traversal path from the database, and
    /// that rejection has to surface as a failure rather than as text.
    #[test]
    fn handler_errors_propagate_rather_than_stringify() {
        let handler = SymgraphHandler::new(Database::in_memory().unwrap(), ".".to_string());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime
            .block_on(handler.blocking_db(None, |_db, _root| Err("something broke".to_string())));
        assert_eq!(result, Err("something broke".to_string()));
    }
}
