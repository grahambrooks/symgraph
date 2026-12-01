//! grep — a text search over the indexed files whose hits come back grouped
//! by the declaration holding them.
//!
//! It replaces the `grep -rn` → `sed -n 'a,bp'` pair an agent otherwise runs:
//! each hit is placed in its innermost declaration (function, method, type…),
//! with that declaration's kind, name and line span, so the next step can be an
//! exact ranged read or a `definition` lookup instead of a guessed range.

use std::collections::BTreeMap;
use std::fs;

use regex::{Regex, RegexBuilder};
use serde::Serialize;

use crate::db::{Database, SymbolHint};
use crate::security::safe_join;
use crate::types::{Node, NodeKind};

use super::constants::effective_limit;
use super::{Page, Render, Resolution, format};

/// Default number of hits shown.
pub const DEFAULT_GREP_LIMIT: u32 = 50;
/// Default lines of context either side of a hit. None: the declaration's
/// span already says what to read next, and on colab's code one line of
/// context made the output ~70–120% larger than `grep -rn`'s (none: 15–40%).
pub const DEFAULT_GREP_CONTEXT: u32 = 0;
/// Ceiling on context, so a request cannot turn a search into a file dump.
const MAX_GREP_CONTEXT: u32 = 10;
/// A matched line longer than this is cut, with an ellipsis.
const MAX_LINE_CHARS: usize = 240;

/// What to search and where.
pub struct GrepQuery<'a> {
    pub pattern: &'a str,
    /// Match the pattern as plain text, not a regular expression.
    pub literal: bool,
    pub ignore_case: bool,
    /// Only files at or under this repo-relative path.
    pub path: Option<&'a str>,
    /// Only inside this symbol's definition.
    pub symbol: Option<&'a str>,
    pub hint: SymbolHint,
    pub context: Option<u32>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

/// One line printed for a group: a hit, or context around one.
#[derive(Serialize)]
pub struct GrepLine {
    pub line: usize,
    pub text: String,
    pub hit: bool,
}

/// Hits inside one declaration (or outside any, at a file's top level).
#[derive(Serialize)]
pub struct GrepGroup {
    /// `None` for top-level code no declaration holds.
    pub kind: Option<String>,
    pub name: Option<String>,
    pub qualified_name: Option<String>,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
    pub hits: usize,
    pub lines: Vec<GrepLine>,
}

#[derive(Serialize)]
pub struct GrepFile {
    pub file: String,
    pub groups: Vec<GrepGroup>,
}

#[derive(Serialize)]
pub struct GrepResult {
    pub pattern: String,
    /// Files searched.
    pub searched: usize,
    pub page: Page,
    pub files: Vec<GrepFile>,
    /// Set when the search was narrowed to one symbol.
    pub resolution: Option<Resolution>,
}

impl Render for GrepResult {
    fn to_markdown(&self) -> String {
        if self.page.total == 0 {
            let mut out = format!(
                "No hits for `{}` in {} files.\n",
                self.pattern, self.searched
            );
            if let Some(r) = &self.resolution {
                out.push_str(&r.note());
            }
            return out;
        }
        let mut out = format!(
            "{} hits for `{}` in {} files ({} searched)\n",
            self.page.describe(),
            self.pattern,
            self.files.len(),
            self.searched
        );
        for f in &self.files {
            out.push('\n');
            out.push_str(&f.file);
            out.push('\n');
            for g in &f.groups {
                match (&g.kind, &g.name, g.start_line, g.end_line) {
                    (Some(kind), Some(name), Some(a), Some(b)) => {
                        out.push_str(&format!("  {kind} `{name}` {a}-{b}\n"))
                    }
                    _ => out.push_str("  (top level)\n"),
                }
                let mut prev: Option<usize> = None;
                for l in &g.lines {
                    if prev.is_some_and(|p| l.line > p + 1) {
                        out.push_str("    …\n");
                    }
                    let sep = if l.hit { ':' } else { '-' };
                    out.push_str(&format!("    {}{} {}\n", l.line, sep, l.text));
                    prev = Some(l.line);
                }
            }
        }
        out.push_str(&self.page.note());
        if let Some(r) = &self.resolution {
            out.push_str(&r.note());
        }
        out
    }
}

/// Kinds that never hold a hit: a hit on a field's line belongs to its struct,
/// one on a parameter's to its function.
fn is_container(kind: NodeKind) -> bool {
    !matches!(
        kind,
        NodeKind::File
            | NodeKind::Parameter
            | NodeKind::Variable
            | NodeKind::Import
            | NodeKind::Export
            | NodeKind::Field
            | NodeKind::EnumMember
            | NodeKind::Property
    )
}

/// The innermost declaration holding `line` (1-based), if any.
fn innermost(nodes: &[Node], line: u32) -> Option<&Node> {
    nodes
        .iter()
        .filter(|n| is_container(n.kind) && n.start_line <= line && line <= n.end_line)
        .min_by_key(|n| n.end_line.saturating_sub(n.start_line))
}

fn compile(q: &GrepQuery) -> Result<Regex, String> {
    let source = if q.literal {
        regex::escape(q.pattern)
    } else {
        q.pattern.to_string()
    };
    RegexBuilder::new(&source)
        .case_insensitive(q.ignore_case)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| format!("invalid pattern: {e}"))
}

fn clip(line: &str) -> String {
    let line = line.trim_end();
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_string(),
    }
}

/// Lines of `path`'s text the search covers: the whole file, or a symbol's span.
struct Target {
    file: String,
    window: Option<(u32, u32)>,
}

pub fn grep(db: &Database, project_root: &str, q: &GrepQuery) -> Result<GrepResult, String> {
    let re = compile(q)?;
    let context = q
        .context
        .unwrap_or(DEFAULT_GREP_CONTEXT)
        .min(MAX_GREP_CONTEXT) as usize;
    let limit = effective_limit(q.limit, DEFAULT_GREP_LIMIT);
    let offset = q.offset.unwrap_or(0) as usize;

    let mut resolution = None;
    let targets: Vec<Target> = match q.symbol {
        Some(symbol) => {
            let matched = db
                .resolve_symbol(symbol, &q.hint)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("symbol '{symbol}' not found"))?;
            resolution = Some(Resolution::of(&matched));
            let n = matched.node;
            vec![Target {
                file: n.file_path,
                window: Some((n.start_line, n.end_line)),
            }]
        }
        None => {
            let prefix = q.path.map(format::normalize_path);
            let prefix = prefix
                .as_deref()
                .map(|p| p.trim_end_matches('/'))
                .filter(|p| !p.is_empty() && *p != ".");
            let mut files = db.indexed_file_paths().map_err(|e| e.to_string())?;
            files.retain(|f| prefix.is_none_or(|p| f == p || f.starts_with(&format!("{p}/"))));
            files.sort();
            files
                .into_iter()
                .map(|file| Target { file, window: None })
                .collect()
        }
    };

    // Every hit, in file then line order: (target index, 0-based line).
    let mut hits: Vec<(usize, usize)> = Vec::new();
    let mut texts: Vec<Option<String>> = Vec::with_capacity(targets.len());
    for (i, t) in targets.iter().enumerate() {
        let text = safe_join(project_root, &t.file)
            .ok()
            .and_then(|p| fs::read_to_string(p).ok());
        if let Some(text) = &text {
            for (n, line) in text.lines().enumerate() {
                let no = n as u32 + 1;
                if t.window.is_some_and(|(a, b)| no < a || no > b) {
                    continue;
                }
                if re.is_match(line) {
                    hits.push((i, n));
                }
            }
        }
        texts.push(text);
    }

    let total = hits.len();
    let shown: Vec<(usize, usize)> = hits.into_iter().skip(offset).take(limit as usize).collect();
    let page = Page::new(total, shown.len(), limit, offset as u32);

    // Group the shown hits: file → declaration → lines.
    let mut by_file: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, n) in &shown {
        by_file.entry(*i).or_default().push(*n);
    }
    let mut files = Vec::new();
    for (i, hit_lines) in by_file {
        let t = &targets[i];
        let Some(text) = &texts[i] else { continue };
        let lines: Vec<&str> = text.lines().collect();
        let nodes = db.get_nodes_by_file(&t.file).map_err(|e| e.to_string())?;
        // Group key: the declaration's index in `nodes`, or None for top level.
        let mut groups: Vec<(Option<usize>, Vec<usize>)> = Vec::new();
        for n in hit_lines {
            let holder = innermost(&nodes, n as u32 + 1)
                .map(|d| nodes.iter().position(|x| std::ptr::eq(x, d)).unwrap_or(0));
            match groups.iter_mut().find(|(h, _)| *h == holder) {
                Some((_, v)) => v.push(n),
                None => groups.push((holder, vec![n])),
            }
        }
        let groups = groups
            .into_iter()
            .map(|(holder, hit_lines)| {
                let decl = holder.map(|k| &nodes[k]);
                // Context stays inside the declaration (or the search window).
                let (lo, hi) = match (decl, t.window) {
                    // Saturating: an index can hold a 0 start line or an inverted span.
                    (Some(d), _) => (
                        (d.start_line as usize).saturating_sub(1),
                        (d.end_line as usize).saturating_sub(1),
                    ),
                    (None, Some((a, b))) => (
                        (a as usize).saturating_sub(1),
                        (b as usize).saturating_sub(1),
                    ),
                    (None, None) => (0, lines.len().saturating_sub(1)),
                };
                let mut printed: BTreeMap<usize, bool> = BTreeMap::new();
                for &n in &hit_lines {
                    let from = n.saturating_sub(context).max(lo);
                    let to = (n + context).min(hi).min(lines.len().saturating_sub(1));
                    for c in from..=to {
                        printed.entry(c).or_insert(false);
                    }
                    printed.insert(n, true);
                }
                GrepGroup {
                    kind: decl.map(|d| d.kind.as_str().to_string()),
                    name: decl.map(|d| d.name.clone()),
                    qualified_name: decl.and_then(|d| d.qualified_name.clone()),
                    start_line: decl.map(|d| d.start_line),
                    end_line: decl.map(|d| d.end_line),
                    hits: hit_lines.len(),
                    lines: printed
                        .into_iter()
                        .map(|(n, hit)| GrepLine {
                            line: n + 1,
                            text: clip(lines[n]),
                            hit,
                        })
                        .collect(),
                }
            })
            .collect();
        files.push(GrepFile {
            file: t.file.clone(),
            groups,
        });
    }

    Ok(GrepResult {
        pattern: q.pattern.to_string(),
        searched: targets.len(),
        page,
        files,
        resolution,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FileRecord, Language, Visibility};

    fn node(kind: NodeKind, name: &str, start: u32, end: u32) -> Node {
        Node {
            id: 0,
            kind,
            name: name.into(),
            qualified_name: None,
            file_path: "src/a.rs".into(),
            start_line: start,
            end_line: end,
            start_column: 0,
            end_column: 0,
            signature: None,
            visibility: Visibility::Public,
            docstring: None,
            is_async: false,
            is_static: false,
            is_exported: false,
            is_test: false,
            is_generated: false,
            language: Language::Rust,
        }
    }

    fn fixture() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/a.rs"),
            "const LIMIT: u32 = 3;\n\
             struct S {\n\
             \x20   limit: u32,\n\
             }\n\
             impl S {\n\
             \x20   fn check(&self) -> bool {\n\
             \x20       let x = 1;\n\
             \x20       self.limit > LIMIT\n\
             \x20   }\n\
             }\n",
        )
        .unwrap();
        let db = Database::in_memory().unwrap();
        db.insert_or_update_file(&FileRecord {
            path: "src/a.rs".into(),
            content_hash: "h".into(),
            language: Language::Rust,
            size: 0,
            modified_at: 0,
            indexed_at: 0,
            node_count: 4,
        })
        .unwrap();
        for n in [
            node(NodeKind::Constant, "LIMIT", 1, 1),
            node(NodeKind::Struct, "S", 2, 4),
            node(NodeKind::Field, "limit", 3, 3),
            node(NodeKind::Method, "check", 6, 9),
            node(NodeKind::Variable, "x", 7, 7),
        ] {
            db.insert_node(&n).unwrap();
        }
        (dir, db)
    }

    fn query(pattern: &str) -> GrepQuery<'_> {
        GrepQuery {
            pattern,
            literal: false,
            ignore_case: false,
            path: None,
            symbol: None,
            hint: SymbolHint::default(),
            context: Some(0),
            limit: None,
            offset: None,
        }
    }

    #[test]
    fn test_grep_groups_hits_by_innermost_declaration() {
        let (dir, db) = fixture();
        let r = grep(
            &db,
            dir.path().to_str().unwrap(),
            &GrepQuery {
                ignore_case: true,
                ..query("limit")
            },
        )
        .unwrap();
        assert_eq!(r.page.total, 3);
        let groups: Vec<_> = r.files[0]
            .groups
            .iter()
            .map(|g| (g.name.clone(), g.hits))
            .collect();
        // The field's hit belongs to its struct; the variable is not a container.
        assert_eq!(
            groups,
            [
                (Some("LIMIT".into()), 1),
                (Some("S".into()), 1),
                (Some("check".into()), 1)
            ]
        );
        let md = r.to_markdown();
        assert!(
            md.contains("  method `check` 6-9\n    8:         self.limit > LIMIT\n"),
            "{md}"
        );
    }

    #[test]
    fn test_grep_context_stays_inside_the_declaration() {
        let (dir, db) = fixture();
        let r = grep(
            &db,
            dir.path().to_str().unwrap(),
            &GrepQuery {
                context: Some(5),
                ..query("self.limit")
            },
        )
        .unwrap();
        let lines: Vec<usize> = r.files[0].groups[0].lines.iter().map(|l| l.line).collect();
        assert_eq!(lines, [6, 7, 8, 9]);
    }

    #[test]
    fn test_grep_in_a_symbol_searches_only_its_span_and_pages() {
        let (dir, db) = fixture();
        let root = dir.path().to_str().unwrap();
        let r = grep(
            &db,
            root,
            &GrepQuery {
                symbol: Some("check"),
                literal: true,
                ..query("LIMIT")
            },
        )
        .unwrap();
        assert_eq!(r.page.total, 1);
        assert_eq!(r.files[0].groups[0].lines[0].line, 8);
        let r = grep(
            &db,
            root,
            &GrepQuery {
                limit: Some(1),
                ignore_case: true,
                ..query("limit")
            },
        )
        .unwrap();
        assert!(r.page.truncated);
        assert!(r.to_markdown().contains("Pass `offset=1`"));
    }

    #[test]
    fn test_grep_rejects_a_bad_pattern_and_reports_no_hits() {
        let (dir, db) = fixture();
        let root = dir.path().to_str().unwrap();
        let err = grep(&db, root, &query("(")).err().unwrap();
        assert!(err.contains("invalid pattern"), "{err}");
        let r = grep(&db, root, &query("nothing_here")).unwrap();
        assert!(r.to_markdown().starts_with("No hits"));
    }
}
