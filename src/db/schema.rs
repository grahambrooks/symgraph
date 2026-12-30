//! Database schema definition

pub const SCHEMA: &str = r#"
-- Files table: tracks indexed files
CREATE TABLE IF NOT EXISTS files (
    path TEXT PRIMARY KEY,
    content_hash TEXT NOT NULL,
    language TEXT NOT NULL,
    size INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    indexed_at INTEGER NOT NULL,
    node_count INTEGER NOT NULL DEFAULT 0
);

-- Nodes table: code symbols (functions, classes, methods, etc.)
CREATE TABLE IF NOT EXISTS nodes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    qualified_name TEXT,
    file_path TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    start_column INTEGER NOT NULL,
    end_column INTEGER NOT NULL,
    signature TEXT,
    visibility TEXT NOT NULL DEFAULT 'unknown',
    docstring TEXT,
    is_async INTEGER NOT NULL DEFAULT 0,
    is_static INTEGER NOT NULL DEFAULT 0,
    is_exported INTEGER NOT NULL DEFAULT 0,
    is_test INTEGER NOT NULL DEFAULT 0,
    is_generated INTEGER NOT NULL DEFAULT 0,
    language TEXT NOT NULL,
    FOREIGN KEY (file_path) REFERENCES files(path)
);

-- Edges table: relationships between nodes
CREATE TABLE IF NOT EXISTS edges (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL,
    target_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    file_path TEXT,
    line INTEGER,
    column INTEGER,
    detail TEXT,
    FOREIGN KEY (source_id) REFERENCES nodes(id),
    FOREIGN KEY (target_id) REFERENCES nodes(id)
);

-- Unresolved references: references that couldn't be resolved during extraction
CREATE TABLE IF NOT EXISTS unresolved_refs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_node_id INTEGER NOT NULL,
    reference_name TEXT NOT NULL,
    kind TEXT NOT NULL,
    file_path TEXT NOT NULL,
    line INTEGER NOT NULL,
    column INTEGER NOT NULL,
    detail TEXT,
    FOREIGN KEY (source_node_id) REFERENCES nodes(id)
);

-- Indexes for efficient queries
-- Reference resolution's working index. Tiers 1 and 2 seek on (name,
-- file_path); the trailing columns are the resolution tiebreak, so the whole
-- candidate row is read from the index and the table is never touched. On an
-- 8,000-file index this took the three tier queries from 35.2s to 1.0s.
--
-- The column order matters more than the width: `(name, kind, file_path)` --
-- the shape first guessed for this -- measured no better than no index at all,
-- because it cannot seek on file_path.
CREATE INDEX IF NOT EXISTS idx_nodes_name_file ON nodes(name, file_path, is_test, is_generated, start_line);
-- `idx_nodes_name` is a strict prefix of the index above, so SQLite serves
-- every bare `name = ?` seek from it instead. Dropped rather than left behind:
-- on an 8,000-file index the redundant copy cost 13 MB and slowed indexing.
DROP INDEX IF EXISTS idx_nodes_name;
CREATE INDEX IF NOT EXISTS idx_nodes_name_lower ON nodes(LOWER(name));
CREATE INDEX IF NOT EXISTS idx_nodes_file_path ON nodes(file_path);
CREATE INDEX IF NOT EXISTS idx_nodes_kind ON nodes(kind);
CREATE INDEX IF NOT EXISTS idx_nodes_qualified_name ON nodes(qualified_name);

CREATE INDEX IF NOT EXISTS idx_edges_source ON edges(source_id);
CREATE INDEX IF NOT EXISTS idx_edges_target ON edges(target_id);
CREATE INDEX IF NOT EXISTS idx_edges_kind ON edges(kind);

CREATE INDEX IF NOT EXISTS idx_unresolved_name ON unresolved_refs(reference_name);

-- Full-text search for symbol names (external-content FTS5 table mirroring nodes)
CREATE VIRTUAL TABLE IF NOT EXISTS nodes_fts USING fts5(name, qualified_name, content=nodes, content_rowid=id);

-- Semantic search: tokenized identifier + docstring for bm25-based scoring.
-- Standalone (not external-content) so we fully control token content.
CREATE VIRTUAL TABLE IF NOT EXISTS nodes_semantic_fts USING fts5(tokens);

CREATE INDEX IF NOT EXISTS idx_nodes_is_test ON nodes(is_test);
CREATE INDEX IF NOT EXISTS idx_nodes_is_generated ON nodes(is_generated);

-- Provenance of the index itself: which schema and which extraction semantics
-- produced these rows. Without it an index built by an older symgraph keeps
-- answering confidently after an upgrade that changed what the rows mean.
CREATE TABLE IF NOT EXISTS index_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

/// Version of the SQL schema above. Bump when a table, column or index changes
/// in a way that makes rows written by an older symgraph unusable.
pub const SCHEMA_VERSION: u32 = 1;

/// Version of the extraction semantics. Bump when indexing starts producing
/// different nodes or edges for the same source — a new edge kind, a changed
/// `is_test` heuristic, a new language, a change to how references resolve —
/// so that indexes built before the change are recognised as stale even though
/// the schema still fits.
///
/// Schema compatibility and extraction compatibility are tracked separately
/// because they fail differently: a schema mismatch cannot be read at all, an
/// extractor mismatch reads fine and quietly answers with the old semantics.
/// History:
/// - v1: initial.
/// - v2: extraction emits `implements`/`extends` edges (F8). Indexes built
///   before this have none, so `symgraph-implementations` would keep
///   answering "none found" against them.
/// - v3: reference resolution rejects a candidate whose kind the reference
///   could not denote — a `calls` landing on a field, say. Indexes built
///   before this carry those edges, and they read as ordinary dependencies.
/// - v4: minified files (`.min.js`, a first line over 2,000 characters) are
///   marked generated, and the dependency graph leaves generated code out. A
///   vendored `mermaid.min.js` had been the top fan-in node of a project.
/// - v5: Rust is read by rust-analyzer's parser. Indexes built before this
///   hold tree-sitter-rust's partial reads of macro-heavy files, and its
///   docstrings, `async`/`static`/test flags, call names and dispatch edges.
/// - v6: a Rust `impl` item and a Go method are qualified by the type that
///   owns them (`Database::health`, `UI::Update`). Before this they carried
///   only their module path, so `EdgeKind::as_str` was one of six `as_str`
///   and a `qualified_name` hint could not tell them apart.
/// - v7: Swift is extracted (tree-sitter-swift). Indexes built before this
///   list `.swift` files with no symbols, and nothing re-reads them until
///   they change.
/// - v8: Emacs Lisp and Common Lisp are extracted. As with v7, indexes built
///   before this list their files with no symbols.
pub const EXTRACTOR_VERSION: u32 = 8;

/// Additive schema migrations applied after CREATE TABLE IF NOT EXISTS.
///
/// Each statement is executed independently; "duplicate column name" errors
/// are ignored to support upgrade-in-place on existing databases.
pub const MIGRATIONS: &[&str] = &[
    "ALTER TABLE nodes ADD COLUMN is_test INTEGER NOT NULL DEFAULT 0",
    "ALTER TABLE nodes ADD COLUMN is_generated INTEGER NOT NULL DEFAULT 0",
    // Optional per-edge detail (e.g. "glob" for `use x::*` imports).
    "ALTER TABLE edges ADD COLUMN detail TEXT",
    "ALTER TABLE unresolved_refs ADD COLUMN detail TEXT",
];
