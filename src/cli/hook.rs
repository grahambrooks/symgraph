//! `symgraph hook pre-read`: a Claude Code `PreToolUse` hook on `Read` that
//! answers a whole-file read of a large code file with the file's outline.
//!
//! Measured over a month of sessions, whole-file reads of code were the one
//! kind of read a declaration lookup clearly beat: ~188k tokens for 52 reads,
//! against ~16k for their outlines. The hook denies such a read and gives the
//! outline as the reason, so the agent reads the part it needs with
//! `offset`/`limit` (or `symgraph-definition` / `symgraph-grep`). Any read with
//! `offset` or `limit` passes, so `limit: 2000` reads a file whole on purpose.
//!
//! It fails open: input it cannot read, a file that is small, not code, not in
//! an existing index, or changed since it was indexed — or any error at all —
//! lets the read through. It never builds or refreshes an index.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::db::Database;
use crate::types::Language;

use super::db_utils::resolve_db;

/// Files shorter than this are read whole without comment.
pub const DEFAULT_MIN_LINES: usize = 300;

/// The hook's stdout for one tool call: a deny decision with the outline, or
/// nothing (`None`) to let the read through.
pub fn pre_read(input: &str) -> Option<String> {
    let call: Value = serde_json::from_str(input).ok()?;
    if call
        .get("tool_name")
        .and_then(Value::as_str)
        .is_some_and(|t| t != "Read")
    {
        return None;
    }
    let tool_input = call.get("tool_input")?;
    let ranged = ["offset", "limit"]
        .iter()
        .any(|k| tool_input.get(k).is_some_and(|v| !v.is_null()));
    if ranged {
        return None;
    }
    let path = PathBuf::from(tool_input.get("file_path")?.as_str()?);
    let path = if path.is_absolute() {
        path
    } else {
        PathBuf::from(call.get("cwd")?.as_str()?).join(path)
    };
    let reason = outline_reason(&path, min_lines())?;
    Some(
        serde_json::json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }})
        .to_string(),
    )
}

/// `SYMGRAPH_PRE_READ_LINES` overrides the threshold.
fn min_lines() -> usize {
    std::env::var("SYMGRAPH_PRE_READ_LINES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_MIN_LINES)
}

/// The deny reason for reading `path` whole, or `None` to allow it.
fn outline_reason(path: &Path, min_lines: usize) -> Option<String> {
    // Cheapest checks first: extension, then size, before any database.
    let ext = path.extension()?.to_str()?;
    if Language::from_extension(ext) == Language::Unknown {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let lines = text.lines().count();
    if lines < min_lines {
        return None;
    }
    let path = path.canonicalize().ok()?;
    let root = path.ancestors().find(|d| d.join(".git").exists())?;
    let root_str = root.to_str()?;
    let resolved = resolve_db(root_str).ok()?;
    if !resolved.path.exists() {
        return None;
    }
    let db = Database::open(&resolved.path).ok()?;
    let rel = path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");

    // Line numbers from a stale index would send the agent to the wrong lines.
    let meta = std::fs::metadata(&path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    if !db.matches_indexed_stat(&rel, meta.len(), mtime).ok()? {
        return None;
    }
    let symbols = crate::ops::file_symbols(&db, &rel, false).ok()?;
    if symbols.symbols.is_empty() {
        return None;
    }
    let outline = crate::ops::outline(&rel, &symbols.symbols, symbols.members_hidden);
    Some(format!(
        "{rel} is {lines} lines (~{} tokens). Its outline is below: read the part you need with \
         offset/limit (a declaration's span is `start-end`: offset start, limit end-start+1), or use \
         symgraph-definition / symgraph-grep. To read the whole file anyway, Read it again with \
         limit: {lines}.\n\n{outline}",
        text.len() / 4
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pre_read_lets_ranged_small_and_other_reads_through() {
        let ranged = r#"{"tool_name":"Read","tool_input":{"file_path":"/x/a.rs","limit":10}}"#;
        assert_eq!(pre_read(ranged), None);
        let other = r#"{"tool_name":"Bash","tool_input":{"command":"cat a.rs"}}"#;
        assert_eq!(pre_read(other), None);
        assert_eq!(pre_read("not json"), None);

        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.rs");
        std::fs::write(&small, "fn f() {}\n").unwrap();
        let call = serde_json::json!({"tool_name": "Read", "tool_input": {"file_path": small}})
            .to_string();
        assert_eq!(pre_read(&call), None, "a small file is read whole");

        let notes = dir.path().join("notes.md");
        std::fs::write(&notes, "line\n".repeat(1000)).unwrap();
        let call = serde_json::json!({"tool_name": "Read", "tool_input": {"file_path": notes}})
            .to_string();
        assert_eq!(pre_read(&call), None, "not code");
    }

    #[test]
    fn test_pre_read_allows_a_large_file_with_no_index() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let big = dir.path().join("big.rs");
        std::fs::write(&big, "fn f() {}\n".repeat(400)).unwrap();
        let call =
            serde_json::json!({"tool_name": "Read", "tool_input": {"file_path": big}}).to_string();
        assert_eq!(
            pre_read(&call),
            None,
            "no index: fail open, never build one"
        );
    }
}
