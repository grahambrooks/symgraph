//! Integration tests for symgraph
//!
//! These tests verify the end-to-end workflow of indexing and querying code.

use std::fs;

use symgraph::cli::{open_project_database, rebuild_project_database};
use symgraph::db::Database;
use symgraph::extraction::Extractor;
use symgraph::graph::Graph;
use symgraph::types::{EdgeKind, FileRecord, Language, NodeKind};
use symgraph::{IndexConfig, build_full_index, index_codebase};
use tempfile::tempdir;

/// Helper to set up a test database with indexed code
fn setup_indexed_db(code: &str, filename: &str) -> Database {
    let db = Database::in_memory().unwrap();

    // Create file record
    let file = FileRecord {
        path: filename.to_string(),
        content_hash: "test_hash".to_string(),
        language: Language::from_extension(
            std::path::Path::new(filename)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or(""),
        ),
        size: code.len() as u64,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file).unwrap();

    // Extract symbols
    let mut extractor = Extractor::new();
    let result = extractor.extract_file(filename, code);

    // Store nodes with ID mapping
    let mut id_map = std::collections::HashMap::new();
    for mut node in result.nodes {
        let old_id = node.id;
        node.id = 0;
        let new_id = db.insert_node(&node).unwrap();
        id_map.insert(old_id, new_id);
    }

    // Store edges with mapped IDs
    for mut edge in result.edges {
        if let (Some(&new_source), Some(&new_target)) =
            (id_map.get(&edge.source_id), id_map.get(&edge.target_id))
        {
            edge.source_id = new_source;
            edge.target_id = new_target;
            db.insert_edge(&edge).unwrap();
        }
    }

    // Store unresolved references
    for mut uref in result.unresolved_refs {
        if let Some(&new_source) = id_map.get(&uref.source_node_id) {
            uref.source_node_id = new_source;
            db.insert_unresolved_ref(&uref).unwrap();
        }
    }

    // Resolve references
    db.resolve_references().unwrap();

    db
}

#[test]
fn test_end_to_end_rust_indexing() {
    let code = r#"
fn main() {
    helper();
    println!("Hello!");
}

fn helper() {
    utility();
}

fn utility() {
    // Does some work
}
"#;

    let db = setup_indexed_db(code, "main.rs");

    // Verify nodes were created
    let stats = db.get_stats().unwrap();
    assert!(stats.total_nodes >= 4); // file + 3 functions

    // Verify we can search for functions
    let results = db.search_nodes("main", None, 10).unwrap();
    assert!(!results.is_empty());
    assert!(results.iter().any(|n| n.name == "main"));

    // Verify we can find the helper function
    let helper = db.find_node_by_name("helper").unwrap();
    assert!(helper.is_some());
}

#[test]
fn test_end_to_end_call_graph() {
    let code = r#"
fn caller() {
    callee();
}

fn callee() {
    // Implementation
}
"#;

    let db = setup_indexed_db(code, "calls.rs");
    let graph = Graph::new(&db);

    // Find callers of callee
    let callers = graph.find_callers("callee", 10).unwrap();
    assert_eq!(callers.len(), 1);
    assert_eq!(callers[0].name, "caller");

    // Find callees of caller
    let callees = graph.find_callees("caller", 10).unwrap();
    assert_eq!(callees.len(), 1);
    assert_eq!(callees[0].name, "callee");
}

#[test]
fn test_end_to_end_impact_analysis() {
    let code = r#"
fn base_function() {
    // Core logic
}

fn direct_user() {
    base_function();
}

fn indirect_user() {
    direct_user();
}
"#;

    let db = setup_indexed_db(code, "impact.rs");
    let graph = Graph::new(&db);

    let analysis = graph.analyze_impact("base_function", 3).unwrap();

    assert!(analysis.root.is_some());
    assert_eq!(analysis.root.as_ref().unwrap().name, "base_function");
    assert!(!analysis.direct_callers.is_empty());
    assert!(analysis.total_impact >= 1);
}

#[test]
fn test_end_to_end_typescript() {
    let code = r#"
interface User {
    name: string;
    age: number;
}

class UserService {
    getUser(id: number): User {
        return { name: "Test", age: 25 };
    }

    saveUser(user: User): void {
        console.log(user);
    }
}

function main(): void {
    const service = new UserService();
    const user = service.getUser(1);
    service.saveUser(user);
}
"#;

    let db = setup_indexed_db(code, "user.ts");

    // Check that interface was extracted
    let results = db.search_nodes("User", None, 10).unwrap();
    assert!(results.iter().any(|n| n.kind == NodeKind::Interface));

    // Check that class was extracted
    let results = db.search_nodes("UserService", None, 10).unwrap();
    assert!(results.iter().any(|n| n.kind == NodeKind::Class));

    // Check that function was extracted
    let main = db.find_node_by_name("main").unwrap();
    assert!(main.is_some());
    // Language may be stored differently, just verify the node exists
    assert_eq!(main.unwrap().kind, NodeKind::Function);
}

#[test]
fn test_end_to_end_python() {
    let code = r#"
class Calculator:
    def __init__(self):
        self.value = 0

    def add(self, x):
        self.value += x
        return self

    def result(self):
        return self.value

def main():
    calc = Calculator()
    calc.add(5).add(3)
    print(calc.result())
"#;

    let db = setup_indexed_db(code, "calc.py");

    // Check class
    let calc = db.find_node_by_name("Calculator").unwrap();
    assert!(calc.is_some());
    assert_eq!(calc.unwrap().kind, NodeKind::Class);

    // Check methods
    let add = db.find_node_by_name("add").unwrap();
    assert!(add.is_some());

    // Check function
    let main = db.find_node_by_name("main").unwrap();
    assert!(main.is_some());
    // Language stored as string, just verify the node exists
    assert_eq!(main.unwrap().kind, NodeKind::Function);
}

#[test]
fn test_database_persistence() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("test.db");

    // Create and populate database
    {
        let db = Database::open(&db_path).unwrap();
        let file = FileRecord {
            path: "test.rs".to_string(),
            content_hash: "abc123".to_string(),
            language: Language::Rust,
            size: 100,
            modified_at: 0,
            indexed_at: 0,
            node_count: 1,
        };
        db.insert_or_update_file(&file).unwrap();

        let mut extractor = Extractor::new();
        let result = extractor.extract_file("test.rs", "fn hello() {}");
        for node in result.nodes {
            db.insert_node(&node).unwrap();
        }
    }

    // Reopen and verify
    {
        let db = Database::open(&db_path).unwrap();
        let stats = db.get_stats().unwrap();
        assert!(stats.total_files >= 1);
        assert!(stats.total_nodes >= 1);

        let file = db.get_file("test.rs").unwrap();
        assert!(file.is_some());
    }
}

#[test]
fn test_build_full_index_populates_empty_target_db() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(
        src.join("main.rs"),
        "fn main() { helper(); }\nfn helper() {}\n",
    )
    .unwrap();

    let db_path = dir.path().join("full-build.db");
    let mut db = Database::open(&db_path).unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..Default::default()
    };

    let stats = build_full_index(&mut db, &config).unwrap();

    assert_eq!(stats.files, 1);
    assert_eq!(stats.skipped, 0);
    assert!(stats.nodes >= 2);
    assert!(db.find_node_by_name("main").unwrap().is_some());
    assert!(db.find_node_by_name("helper").unwrap().is_some());
    assert!(!db.semantic_search("helper", 10).unwrap().is_empty());
}

#[test]
fn test_index_reports_unsupported_source_types() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    // Supported source that gets indexed.
    fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
    // Source code symgraph has no parser for -> reported.
    fs::write(src.join("app.zig"), "pub fn main() void {}\n").unwrap();
    // Source whose language is known but not in the default allow-list -> reported.
    fs::write(src.join("C.php"), "<?php class C {}\n").unwrap();
    // Non-source files -> never reported as unsupported source types.
    fs::write(src.join("README.md"), "# hi\n").unwrap();
    fs::write(src.join("data.json"), "{\"a\":1}\n").unwrap();

    let db_path = dir.path().join("unsupported.db");
    let mut db = Database::open(&db_path).unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..Default::default()
    };

    let stats = build_full_index(&mut db, &config).unwrap();

    assert_eq!(stats.files, 1, "only the .rs file is indexed");
    assert_eq!(stats.unsupported_types.get("zig"), Some(&1));
    assert_eq!(stats.unsupported_types.get("php"), Some(&1));
    assert!(
        !stats.unsupported_types.contains_key("md"),
        "docs are not source"
    );
    assert!(
        !stats.unsupported_types.contains_key("json"),
        "data files are not source"
    );
    assert!(
        !stats.unsupported_types.contains_key("rs"),
        "indexed types are not reported"
    );
}

#[test]
fn test_rebuild_project_database_replaces_stale_rows() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("old.rs"), "fn old_symbol() {}\n").unwrap();

    let project_root = dir.path().display().to_string();
    let mut db = open_project_database(&project_root).unwrap();
    let config = IndexConfig {
        root: project_root.clone(),
        ..Default::default()
    };

    rebuild_project_database(&mut db, &config).unwrap();
    assert!(db.find_node_by_name("old_symbol").unwrap().is_some());

    fs::remove_file(src.join("old.rs")).unwrap();
    fs::write(src.join("new.rs"), "fn new_symbol() {}\n").unwrap();

    rebuild_project_database(&mut db, &config).unwrap();

    assert!(db.find_node_by_name("old_symbol").unwrap().is_none());
    assert!(db.find_node_by_name("new_symbol").unwrap().is_some());
    assert_eq!(db.get_stats().unwrap().total_files, 1);
}

#[test]
fn test_rebuild_project_database_keeps_live_db_on_failure() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("live.rs"), "fn live_symbol() {}\n").unwrap();

    let project_root = dir.path().display().to_string();
    let mut db = open_project_database(&project_root).unwrap();
    let good_config = IndexConfig {
        root: project_root.clone(),
        ..Default::default()
    };
    rebuild_project_database(&mut db, &good_config).unwrap();

    let bad_config = IndexConfig {
        root: src.join("live.rs").display().to_string(),
        ..Default::default()
    };
    assert!(rebuild_project_database(&mut db, &bad_config).is_err());

    assert!(db.find_node_by_name("live_symbol").unwrap().is_some());
}

#[test]
fn test_incremental_indexing() {
    let db = Database::in_memory().unwrap();

    // First index
    let file1 = FileRecord {
        path: "module.rs".to_string(),
        content_hash: "hash_v1".to_string(),
        language: Language::Rust,
        size: 100,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file1).unwrap();

    // Check that file doesn't need reindexing with same hash
    assert!(!db.needs_reindex("module.rs", "hash_v1").unwrap());

    // Check that file needs reindexing with different hash
    assert!(db.needs_reindex("module.rs", "hash_v2").unwrap());

    // Check that new file needs indexing
    assert!(db.needs_reindex("new_file.rs", "any_hash").unwrap());
}

#[test]
fn test_multi_file_references() {
    let db = Database::in_memory().unwrap();

    // Set up two files
    for path in ["file1.rs", "file2.rs"] {
        let file = FileRecord {
            path: path.to_string(),
            content_hash: "hash".to_string(),
            language: Language::Rust,
            size: 100,
            modified_at: 0,
            indexed_at: 0,
            node_count: 0,
        };
        db.insert_or_update_file(&file).unwrap();
    }

    // Extract and insert nodes from both files
    let mut extractor = Extractor::new();

    let result1 = extractor.extract_file("file1.rs", "fn shared_helper() {}");
    let mut id_map1 = std::collections::HashMap::new();
    for mut node in result1.nodes {
        let old_id = node.id;
        node.id = 0;
        let new_id = db.insert_node(&node).unwrap();
        id_map1.insert(old_id, new_id);
    }

    let result2 = extractor.extract_file("file2.rs", "fn caller() { shared_helper(); }");
    let mut id_map2 = std::collections::HashMap::new();
    for mut node in result2.nodes {
        let old_id = node.id;
        node.id = 0;
        let new_id = db.insert_node(&node).unwrap();
        id_map2.insert(old_id, new_id);
    }

    // Insert unresolved references
    for mut uref in result2.unresolved_refs {
        if let Some(&new_source) = id_map2.get(&uref.source_node_id) {
            uref.source_node_id = new_source;
            db.insert_unresolved_ref(&uref).unwrap();
        }
    }

    // Resolve cross-file references
    let resolved = db.resolve_references().unwrap();
    assert!(resolved >= 1);

    // Verify the cross-file call was resolved
    let graph = Graph::new(&db);
    let callers = graph.find_callers("shared_helper", 10).unwrap();
    assert!(!callers.is_empty());
}

#[test]
fn test_contains_relationship() {
    let code = r#"
mod outer {
    fn inner() {}
}
"#;

    let db = setup_indexed_db(code, "nested.rs");

    // Should have contains edges
    let stats = db.get_stats().unwrap();
    assert!(stats.total_edges > 0);
}

#[test]
fn test_search_with_limit() {
    let db = Database::in_memory().unwrap();
    let file = FileRecord {
        path: "many.rs".to_string(),
        content_hash: "hash".to_string(),
        language: Language::Rust,
        size: 1000,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file).unwrap();

    // Insert many similar nodes
    let mut extractor = Extractor::new();
    let code = (0..20)
        .map(|i| format!("fn process_item_{}() {{}}", i))
        .collect::<Vec<_>>()
        .join("\n");

    let result = extractor.extract_file("many.rs", &code);
    for mut node in result.nodes {
        node.id = 0;
        db.insert_node(&node).unwrap();
    }

    // Search with limit
    let results = db.search_nodes("process", None, 5).unwrap();
    assert_eq!(results.len(), 5);

    let results = db.search_nodes("process", None, 100).unwrap();
    assert_eq!(results.len(), 20);
}

#[test]
fn test_large_codebase_simulation() {
    let db = Database::in_memory().unwrap();

    // Simulate a large codebase with interdependent files
    let file_a = FileRecord {
        path: "a.rs".to_string(),
        content_hash: "hash_a".to_string(),
        language: Language::Rust,
        size: 500,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file_a).unwrap();

    let file_b = FileRecord {
        path: "b.rs".to_string(),
        content_hash: "hash_b".to_string(),
        language: Language::Rust,
        size: 600,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file_b).unwrap();

    let file_c = FileRecord {
        path: "c.rs".to_string(),
        content_hash: "hash_c".to_string(),
        language: Language::Rust,
        size: 700,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file_c).unwrap();

    // Extract and insert nodes for each file
    let mut extractor = Extractor::new();
    let code_a = "pub fn a() { b(); }";
    let code_b = "pub fn b() { c(); }";
    let code_c = "pub fn c() { a(); }";

    let result_a = extractor.extract_file("a.rs", code_a);
    let mut node_id_a = None;
    for node in result_a.nodes {
        let id = db.insert_node(&node).unwrap();
        if node.kind == NodeKind::Function && node.name == "a" {
            node_id_a = Some(id);
        }
    }
    let node_id_a = node_id_a.expect("Function 'a' not found");

    let result_b = extractor.extract_file("b.rs", code_b);
    let mut node_id_b = None;
    for node in result_b.nodes {
        let id = db.insert_node(&node).unwrap();
        if node.kind == NodeKind::Function && node.name == "b" {
            node_id_b = Some(id);
        }
    }
    let node_id_b = node_id_b.expect("Function 'b' not found");

    let result_c = extractor.extract_file("c.rs", code_c);
    let mut node_id_c = None;
    for node in result_c.nodes {
        let id = db.insert_node(&node).unwrap();
        if node.kind == NodeKind::Function && node.name == "c" {
            node_id_c = Some(id);
        }
    }
    let node_id_c = node_id_c.expect("Function 'c' not found");

    // Manually create edges to simulate cross-file calls
    let edge_ab = symgraph::types::Edge {
        id: 0,
        source_id: node_id_a,
        target_id: node_id_b,
        kind: EdgeKind::Calls,
        file_path: Some("a.rs".to_string()),
        line: None,
        column: None,
        detail: None,
    };
    db.insert_edge(&edge_ab).unwrap();

    let edge_bc = symgraph::types::Edge {
        id: 0,
        source_id: node_id_b,
        target_id: node_id_c,
        kind: EdgeKind::Calls,
        file_path: Some("b.rs".to_string()),
        line: None,
        column: None,
        detail: None,
    };
    db.insert_edge(&edge_bc).unwrap();

    let edge_ca = symgraph::types::Edge {
        id: 0,
        source_id: node_id_c,
        target_id: node_id_a,
        kind: EdgeKind::Calls,
        file_path: Some("c.rs".to_string()),
        line: None,
        column: None,
        detail: None,
    };
    db.insert_edge(&edge_ca).unwrap();

    // Resolve references across the codebase (none to resolve since edges are already created)
    let resolved = db.resolve_references().unwrap();
    // No unresolved references in this test since we created edges directly
    assert_eq!(resolved, 0);

    // Perform impact analysis on an exported function
    let graph = Graph::new(&db);
    let analysis = graph.analyze_impact("a", 3).unwrap();

    assert!(analysis.root.is_some());
    assert_eq!(analysis.root.as_ref().unwrap().name, "a");
    assert!(!analysis.direct_callers.is_empty());
    assert!(analysis.total_impact >= 1);
}

#[test]
fn test_incremental_reindexing() {
    let db = Database::in_memory().unwrap();

    // Initial indexing
    let file = FileRecord {
        path: "module.rs".to_string(),
        content_hash: "hash_v1".to_string(),
        language: Language::Rust,
        size: 100,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file).unwrap();

    // Simulate a change by updating the content hash
    let updated_file = FileRecord {
        path: "module.rs".to_string(),
        content_hash: "hash_v2".to_string(),
        language: Language::Rust,
        size: 100,
        modified_at: 1,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&updated_file).unwrap();

    // Ensure the file is NOT marked for reindexing when hash matches
    assert!(!db.needs_reindex("module.rs", "hash_v2").unwrap());

    // But IS marked for reindexing when hash differs
    assert!(db.needs_reindex("module.rs", "hash_v3").unwrap());
}

#[test]
fn test_cross_file_references() {
    let db = Database::in_memory().unwrap();

    // Set up two files
    for path in ["file1.rs", "file2.rs"] {
        let file = FileRecord {
            path: path.to_string(),
            content_hash: "hash".to_string(),
            language: Language::Rust,
            size: 100,
            modified_at: 0,
            indexed_at: 0,
            node_count: 0,
        };
        db.insert_or_update_file(&file).unwrap();
    }

    // Extract and insert nodes from both files
    let mut extractor = Extractor::new();

    let result1 = extractor.extract_file("file1.rs", "fn shared_helper() {}");
    let mut id_map1 = std::collections::HashMap::new();
    for mut node in result1.nodes {
        let old_id = node.id;
        node.id = 0;
        let new_id = db.insert_node(&node).unwrap();
        id_map1.insert(old_id, new_id);
    }

    let result2 = extractor.extract_file("file2.rs", "fn caller() { shared_helper(); }");
    let mut id_map2 = std::collections::HashMap::new();
    for mut node in result2.nodes {
        let old_id = node.id;
        node.id = 0;
        let new_id = db.insert_node(&node).unwrap();
        id_map2.insert(old_id, new_id);
    }

    // Insert unresolved references
    for mut uref in result2.unresolved_refs {
        if let Some(&new_source) = id_map2.get(&uref.source_node_id) {
            uref.source_node_id = new_source;
            db.insert_unresolved_ref(&uref).unwrap();
        }
    }

    // Resolve cross-file references
    let resolved = db.resolve_references().unwrap();
    assert!(resolved >= 1);

    // Verify the cross-file call was resolved
    let graph = Graph::new(&db);
    let callers = graph.find_callers("shared_helper", 10).unwrap();
    assert!(!callers.is_empty());
}

#[test]
fn test_search_performance() {
    let db = Database::in_memory().unwrap();
    let file = FileRecord {
        path: "many.rs".to_string(),
        content_hash: "hash".to_string(),
        language: Language::Rust,
        size: 1000,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    };
    db.insert_or_update_file(&file).unwrap();

    // Insert many similar nodes
    let mut extractor = Extractor::new();
    let code = (0..1000)
        .map(|i| format!("fn process_item_{}() {{}}", i))
        .collect::<Vec<_>>()
        .join("\n");

    let result = extractor.extract_file("many.rs", &code);
    for mut node in result.nodes {
        node.id = 0;
        db.insert_node(&node).unwrap();
    }

    // Measure search performance with limit
    let start = std::time::Instant::now();
    let results = db.search_nodes("process", None, 10).unwrap();
    let duration = start.elapsed();
    assert_eq!(results.len(), 10);
    assert!(
        duration.as_millis() < 50,
        "Search took too long: {:?}",
        duration
    );

    let start = std::time::Instant::now();
    let results = db.search_nodes("process", None, 100).unwrap();
    let duration = start.elapsed();
    assert_eq!(results.len(), 100);
    assert!(
        duration.as_millis() < 100,
        "Search took too long: {:?}",
        duration
    );
}

/// Stress test: exercise the periodic-commit / WAL-checkpoint branch for
/// in-place incremental indexing by crossing CHECKPOINT_INTERVAL (200).
/// Uses an on-disk database to mirror the write path that still batches
/// commits mid-loop.
#[test]
fn test_incremental_index_codebase_periodic_checkpoint() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();

    // 250 small Rust files — enough to cross the 200-file checkpoint boundary.
    for i in 0..250 {
        let path = src.join(format!("mod_{:03}.rs", i));
        let body = format!(
            "pub fn handler_{i}() {{ helper_{i}(); }}\nfn helper_{i}() {{}}\n",
            i = i
        );
        fs::write(&path, body).unwrap();
    }

    let db_path = dir.path().join("symgraph.db");
    let mut db = Database::open(&db_path).unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..Default::default()
    };

    let stats = index_codebase(&mut db, &config).expect("index_codebase failed");
    assert_eq!(stats.files, 250);
    assert!(stats.nodes >= 500);
}

// ===========================================================================
// Index provenance and coverage (review findings C6, F5)
// ===========================================================================

fn write(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// A completed full build stamps its provenance, so the index reads as current
/// rather than as one that predates version tracking.
#[test]
fn test_full_build_stamps_provenance() {
    let dir = tempdir().unwrap();
    write(&dir.path().join("src/lib.rs"), "pub fn hello() {}\n");

    let mut db = open_project_database(&dir.path().display().to_string()).unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..Default::default()
    };
    rebuild_project_database(&mut db, &config).unwrap();

    assert!(
        db.staleness().unwrap().is_none(),
        "a freshly built index must not read as stale"
    );
    let version = db.index_version().unwrap().expect("provenance recorded");
    assert!(version.built_at > 0);
}

/// An incremental pass only revisits changed files, so running one over a
/// stale index would leave the untouched rows in their old semantics. It must
/// refuse rather than produce a half-migrated index.
#[test]
fn test_incremental_index_refuses_a_stale_index() {
    let dir = tempdir().unwrap();
    write(&dir.path().join("src/lib.rs"), "pub fn hello() {}\n");
    let root = dir.path().display().to_string();

    // Stand in for an index written by an older symgraph: it has rows, but no
    // recorded provenance, which is exactly what an upgrade finds on disk.
    let mut db = open_project_database(&root).unwrap();
    db.insert_or_update_file(&FileRecord {
        path: "src/lib.rs".to_string(),
        content_hash: "stale".to_string(),
        language: Language::Rust,
        size: 0,
        modified_at: 0,
        indexed_at: 0,
        node_count: 0,
    })
    .unwrap();
    assert!(db.staleness().unwrap().is_some());

    let config = IndexConfig {
        root: root.clone(),
        ..Default::default()
    };
    let err = index_codebase(&mut db, &config).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("stale"), "got: {msg}");
    assert!(
        msg.contains("reindex"),
        "error should say how to fix it: {msg}"
    );
}

/// A file past the size cap is skipped and counted, not silently absorbed.
#[test]
fn test_oversized_files_are_skipped_and_counted() {
    let dir = tempdir().unwrap();
    write(&dir.path().join("src/small.rs"), "pub fn small() {}\n");
    // One long line, as a minified bundle would be.
    let big = format!("pub fn big() {{ {} }}\n", "let _x = 1; ".repeat(20_000));
    write(&dir.path().join("src/big.rs"), &big);

    let mut db = Database::in_memory().unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        max_file_bytes: 4096,
        ..Default::default()
    };
    let stats = build_full_index(&mut db, &config).unwrap();

    assert_eq!(stats.skipped_too_large, 1);
    assert!(db.find_node_by_name("small").unwrap().is_some());
    assert!(
        db.find_node_by_name("big").unwrap().is_none(),
        "the oversized file must not be indexed"
    );
}

/// A cap of 0 disables the limit rather than skipping everything.
#[test]
fn test_zero_max_file_bytes_disables_the_cap() {
    let dir = tempdir().unwrap();
    write(&dir.path().join("src/lib.rs"), "pub fn hello() {}\n");

    let mut db = Database::in_memory().unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        max_file_bytes: 0,
        ..Default::default()
    };
    let stats = build_full_index(&mut db, &config).unwrap();

    assert_eq!(stats.skipped_too_large, 0);
    assert!(db.find_node_by_name("hello").unwrap().is_some());
}

/// A file the parser could only partially understand still contributes the
/// symbols it recovered, and is counted so the gap is visible.
#[test]
fn test_partial_parses_are_counted_but_still_indexed() {
    let dir = tempdir().unwrap();
    write(&dir.path().join("src/good.rs"), "pub fn good() {}\n");
    write(
        &dir.path().join("src/broken.rs"),
        "pub fn recovered() {}\npub fn broken( {\n",
    );

    let mut db = Database::in_memory().unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..Default::default()
    };
    let stats = build_full_index(&mut db, &config).unwrap();

    assert_eq!(stats.parse_failures, 1, "the broken file should be counted");
    assert!(
        db.find_node_by_name("recovered").unwrap().is_some(),
        "symbols recovered before the syntax error should still be indexed"
    );
    assert!(db.find_node_by_name("good").unwrap().is_some());
}

/// Clean sources produce no parse failures — the counter must not fire on
/// ordinary code.
#[test]
fn test_clean_sources_report_no_parse_failures() {
    let dir = tempdir().unwrap();
    write(
        &dir.path().join("src/lib.rs"),
        "pub fn a() {}\npub fn b() {}\n",
    );

    let mut db = Database::in_memory().unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..Default::default()
    };
    let stats = build_full_index(&mut db, &config).unwrap();
    assert_eq!(stats.parse_failures, 0);
}

/// Indexed paths are keyed on forward slashes on every platform, so a caller
/// can pass the `src/foo.rs` form regardless of where the index was built.
/// On Windows these used to be stored as `src\foo.rs`, and every lookup by
/// path silently returned nothing.
#[test]
fn test_indexed_paths_use_forward_slashes() {
    let dir = tempdir().unwrap();
    write(
        &dir.path().join("src/nested/deep.rs"),
        "pub fn buried() {}\n",
    );

    let mut db = Database::in_memory().unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..Default::default()
    };
    build_full_index(&mut db, &config).unwrap();

    let node = db
        .find_node_by_name("buried")
        .unwrap()
        .expect("symbol indexed");
    assert_eq!(node.file_path, "src/nested/deep.rs");
    assert!(
        !node.file_path.contains('\\'),
        "indexed path must not carry a native separator: {}",
        node.file_path
    );

    // And the path works as a lookup key in the form a caller would type it,
    // which is the thing that was broken.
    assert!(
        !db.get_nodes_by_file("src/nested/deep.rs")
            .unwrap()
            .is_empty(),
        "a forward-slash path must find the file's symbols"
    );
}

/// A project with a shell library, a script that uses it with no extension,
/// a script in a language symgraph can't parse, and plain text.
fn shell_project() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    for (path, text) in [
        ("lib/util.sh", "deploy() {\n    ls -l\n}\n"),
        (
            "bin/run",
            "#!/usr/bin/env bash\nsource lib/util.sh\nmain() {\n    deploy \"$@\"\n}\nmain \"$@\"\n",
        ),
        ("bin/report", "#!/usr/bin/env perl\nsub report { 1 }\n"),
        ("README", "deploy() { not code; }\n"),
    ] {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir
}

fn index_shell_project(dir: &tempfile::TempDir, config: IndexConfig) -> (Database, u64) {
    let mut db = Database::in_memory().unwrap();
    let config = IndexConfig {
        root: dir.path().display().to_string(),
        ..config
    };
    let stats = build_full_index(&mut db, &config).unwrap();
    (db, stats.files)
}

#[test]
fn test_shell_scripts_call_across_files_by_shebang() {
    let dir = shell_project();
    let (db, files) = index_shell_project(&dir, IndexConfig::default());
    // util.sh by its extension, bin/run by its `#!` line; perl and text skipped.
    assert_eq!(files, 2);
    let callers = Graph::new(&db).find_callers("deploy", 10).unwrap();
    assert_eq!(callers.len(), 1, "{callers:?}");
    assert_eq!(callers[0].name, "main");
    assert_eq!(callers[0].file_path, "bin/run");
    assert_eq!(callers[0].language, Language::Bash);
}

/// Swift is in the default index, calls resolve across files, and SwiftPM's
/// `.build` (dependency checkouts, build output) stays out of it.
#[test]
fn test_swift_calls_across_files_without_dot_build() {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in [
        (
            "Sources/App/Circle.swift",
            "struct Circle {\n    func area() -> Double { square(2) }\n}\n",
        ),
        (
            "Sources/App/Math.swift",
            "func square(_ x: Double) -> Double { x * x }\n",
        ),
        (
            ".build/checkouts/dep/Dep.swift",
            "func useSquare() { square(1) }\n",
        ),
    ] {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let (db, files) = index_shell_project(&dir, IndexConfig::default());
    assert_eq!(files, 2);
    let callers = Graph::new(&db).find_callers("square", 10).unwrap();
    let names: Vec<_> = callers.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"area"), "{callers:?}");
    assert!(!names.contains(&"useSquare"), "{callers:?}");
    assert!(callers.iter().all(|c| c.language == Language::Swift));
}

/// Both Lisps are in the default index and calls resolve across files: by
/// name in Emacs Lisp, whatever the case or package prefix in Common Lisp.
#[test]
fn test_lisp_calls_across_files() {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in [
        ("app-util.el", "(defun app-util-size (x) (length x))\n"),
        (
            "app.el",
            "(require 'app-util)\n(defun app-run (x) (when x (app-util-size x)))\n",
        ),
        (
            "src/shape.lisp",
            "(in-package :shapes)\n(defun area (side) (* side side))\n",
        ),
        (
            "src/main.lisp",
            "(in-package :main)\n(defun report () (print (SHAPES:AREA 2)))\n",
        ),
    ] {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let (db, files) = index_shell_project(&dir, IndexConfig::default());
    assert_eq!(files, 4);
    for (callee, caller, language) in [
        ("app-util-size", "app-run", Language::Elisp),
        ("area", "report", Language::CommonLisp),
    ] {
        let callers = Graph::new(&db).find_callers(callee, 10).unwrap();
        assert_eq!(callers.len(), 1, "{callers:?}");
        assert_eq!(callers[0].name, caller);
        assert_eq!(callers[0].language, language);
    }
}

#[test]
fn test_shebang_detection_follows_the_config() {
    let dir = shell_project();

    // Off: only the `.sh` file.
    let config = IndexConfig {
        shebang: symgraph::Shebang::Off,
        ..Default::default()
    };
    assert_eq!(index_shell_project(&dir, config).1, 1);

    // A script found by its `#!` line passes the allow-list as its
    // language's extension.
    let config = IndexConfig {
        extensions: vec!["sh".into()],
        ..Default::default()
    };
    assert_eq!(index_shell_project(&dir, config).1, 2);
    let config = IndexConfig {
        extensions: vec!["rs".into()],
        ..Default::default()
    };
    assert_eq!(index_shell_project(&dir, config).1, 0);

    // The caller's own reading: here, perl is "shell" and bash is nothing.
    let config = IndexConfig {
        shebang: symgraph::Shebang::Custom(|line| {
            if line.ends_with("perl") {
                Language::Bash
            } else {
                Language::Unknown
            }
        }),
        ..Default::default()
    };
    let (db, files) = index_shell_project(&dir, config);
    assert_eq!(files, 2);
    assert!(db.find_node_by_name("main").unwrap().is_none());
}
