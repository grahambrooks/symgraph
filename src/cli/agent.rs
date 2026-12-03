//! `symgraph agent install | uninstall | status`: put symgraph in front of an
//! agent. Ported from colab's `agent` command, so the two tools install alike.
//!
//! For each tool asked for (or found on the machine), install writes only what
//! symgraph owns, and uninstall removes only that:
//!
//! | Tool | What | Where (project) | Where (`--user`) |
//! | ---- | ---- | --------------- | ---------------- |
//! | Claude Code | MCP server `symgraph` | `.mcp.json` | `claude mcp add --scope user` |
//! | Claude Code | pre-read hook | `.claude/settings.json` | `~/.claude/settings.json` |
//! | Claude Code | the skill | `.claude/skills/symgraph/` | `~/.claude/skills/symgraph/` |
//! | Cursor | MCP server `symgraph` | `.cursor/mcp.json` | `~/.cursor/mcp.json` |
//! | Cursor | the skill, as a rule | `.cursor/rules/symgraph.mdc` | — |
//! | Codex | MCP server `symgraph` | `~/.codex/config.toml` | `~/.codex/config.toml` |
//! | Codex | how to use symgraph | `AGENTS.md`, block `symgraph` | `~/.codex/AGENTS.md` |
//!
//! Claude Code owns `~/.claude.json`, so symgraph only reads it and changes
//! it through `claude mcp`. Install compares by meaning, not bytes: a second
//! run changes nothing and says so. Uninstall keeps everything else in a file
//! as it was and deletes a file left with nothing in it. A file symgraph would
//! edit that does not parse is an error, never overwritten.
//!
//! Writing asks first. In a terminal, install and uninstall show every change
//! as a diff and ask once; `--yes` skips the question. Without a terminal and
//! without `--yes`, they show the diff, write nothing and exit 2. `--dry-run`
//! only shows. `status` reports what is installed and which `symgraph` the
//! agents will run, since an older binary earlier on `PATH` (a leftover
//! Homebrew install, say) silently shadows the one just built.

use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

/// What `agent` was asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Install,
    Uninstall,
    Status,
}

/// An agent symgraph can be wired into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Claude,
    Cursor,
    Codex,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Cursor => "cursor",
            Tool::Codex => "codex",
        }
    }
}

/// The parsed command line.
#[derive(Debug, Clone)]
pub struct Options {
    pub action: Action,
    /// Tools named with `--claude` / `--cursor` / `--codex`; empty means "the ones found".
    pub tools: Vec<Tool>,
    /// Leave the Claude Code hook out.
    pub no_hook: bool,
    /// The project (ignored with `user`).
    pub project: PathBuf,
    /// Every project of the user's, not one.
    pub user: bool,
    pub dry_run: bool,
    /// Write without asking.
    pub yes: bool,
    pub json: bool,
}

/// One file's change: its text before and after (`None`: absent).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileEdit {
    tool: Tool,
    path: PathBuf,
    before: Option<String>,
    after: Option<String>,
}

impl FileEdit {
    fn changes(&self) -> bool {
        self.before != self.after
    }
}

/// The skill, as shipped in this repository.
const SKILL: &[(&str, &str)] = &[(
    "SKILL.md",
    include_str!("../../.claude/skills/symgraph/SKILL.md"),
)];

/// A change made by running the agent's own CLI, for a file symgraph must not
/// rewrite itself (`~/.claude.json`, which Claude Code keeps rewriting).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CommandStep {
    tool: Tool,
    /// What it changes, for the report.
    what: &'static str,
    /// The command; `None` when nothing needs doing.
    argv: Option<Vec<&'static str>>,
    status: &'static str,
}

const CLAUDE_MCP_ADD: &[&str] = &[
    "claude", "mcp", "add", "--scope", "user", "symgraph", "--", "symgraph", "serve",
];
const CLAUDE_MCP_REMOVE: &[&str] = &["claude", "mcp", "remove", "--scope", "user", "symgraph"];

/// A Claude Code hook symgraph installs; uninstall finds it by `mark`.
struct Hook {
    event: &'static str,
    matcher: &'static str,
    command: &'static str,
    mark: &'static str,
    timeout: u64,
}

impl Hook {
    fn entry(&self) -> Value {
        json!({
            "matcher": self.matcher,
            "hooks": [{"type": "command", "command": self.command, "timeout": self.timeout}]
        })
    }
}

/// A whole-file `Read` of a large code file answered with its outline. It
/// needs no project configuration, so it is installed in both scopes.
const PRE_READ: Hook = Hook {
    event: "PreToolUse",
    matcher: "Read",
    command: "symgraph hook pre-read 2>/dev/null || true",
    mark: "symgraph hook pre-read",
    timeout: 10,
};

const HOOKS: &[&Hook] = &[&PRE_READ];

/// The managed block's name in `AGENTS.md`, as colab's `markdown::block` writes it.
const BLOCK: &str = "symgraph";

const AGENTS_BLOCK: &str = "## symgraph

For symbol-level questions (where is X defined, who calls it, what breaks
if it changes), use symgraph rather than grep: its MCP server
(`symgraph serve`) offers `symgraph-search`, `-definition`, `-callers`,
`-references`, `-impact` and `-grep`, and the CLI the same commands. Search
code text with `symgraph grep <pattern>` instead of `grep -n` then
`sed -n`: each hit comes back under the declaration holding it, with its
line span. `symgraph file <path>` gives a file's outline. When a name is
shared, pass a qualified one as the symbol (`Type::method`,
`module::function`, `pkg.Func`) to get the definition you mean.";

fn mcp_entry() -> Value {
    json!({"command": "symgraph", "args": ["serve"]})
}

/// Whether an MCP entry is the one symgraph installs (whatever else it carries).
fn is_ours(entry: &Value) -> bool {
    entry["command"] == "symgraph" && entry["args"] == json!(["serve"])
}

fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn parse_json(path: &Path, text: Option<&str>) -> Result<Value> {
    match text {
        None => Ok(json!({})),
        Some(t) if t.trim().is_empty() => Ok(json!({})),
        Some(t) => {
            let value: Value = serde_json::from_str(t).map_err(|e| {
                anyhow!(
                    "{}: not valid JSON ({e}); symgraph leaves it alone, fix it and rerun",
                    path.display()
                )
            })?;
            if !value.is_object() {
                bail!(
                    "{}: not a JSON object; symgraph leaves it alone",
                    path.display()
                );
            }
            Ok(value)
        }
    }
}

/// `new` as the file's text: unchanged when equal by meaning, `None` when empty.
fn json_text(before: Option<&str>, old: &Value, new: &Value) -> Option<String> {
    if new == old {
        return before.map(str::to_string);
    }
    if new.as_object().is_some_and(serde_json::Map::is_empty) {
        return None;
    }
    Some(serde_json::to_string_pretty(new).unwrap_or_default() + "\n")
}

/// `.mcp.json` / `.cursor/mcp.json`: `mcpServers.symgraph` set or removed.
/// An entry that already runs `symgraph serve` is left as it is (its `env`,
/// `autoApprove` and the rest are the user's).
fn mcp_json(tool: Tool, path: PathBuf, install: bool) -> Result<FileEdit> {
    let before = read(&path)?;
    let old = parse_json(&path, before.as_deref())?;
    let mut new = old.clone();
    let root = new.as_object_mut().expect("parse_json gives an object");
    if install {
        let servers = root.entry("mcpServers").or_insert_with(|| json!({}));
        let Some(servers) = servers.as_object_mut() else {
            bail!(
                "{}: `mcpServers` is not an object; symgraph leaves it alone",
                path.display()
            );
        };
        if !servers.get("symgraph").is_some_and(is_ours) {
            servers.insert("symgraph".into(), mcp_entry());
        }
    } else if let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) {
        servers.remove("symgraph");
        if servers.is_empty() {
            root.remove("mcpServers");
        }
    }
    let after = json_text(before.as_deref(), &old, &new);
    Ok(FileEdit {
        tool,
        path,
        before,
        after,
    })
}

/// `.claude/settings.json`: each of `wanted` added once; uninstall removes
/// every hook of symgraph's. Other hooks, on any matcher, are never touched.
fn claude_settings(path: PathBuf, install: bool, wanted: &[&Hook]) -> Result<FileEdit> {
    let before = read(&path)?;
    let old = parse_json(&path, before.as_deref())?;
    let mut new = old.clone();
    let root = new.as_object_mut().expect("parse_json gives an object");
    if install {
        for hook in wanted {
            let ours = |h: &Value| h["command"].as_str().is_some_and(|c| c.contains(hook.mark));
            let hooks = root.entry("hooks").or_insert_with(|| json!({}));
            let event = hooks
                .as_object_mut()
                .ok_or_else(|| anyhow!("{}: `hooks` is not an object", path.display()))?
                .entry(hook.event)
                .or_insert_with(|| json!([]));
            let list = event.as_array_mut().ok_or_else(|| {
                anyhow!("{}: `hooks.{}` is not a list", path.display(), hook.event)
            })?;
            let present = list.iter().any(|entry| {
                entry["hooks"]
                    .as_array()
                    .is_some_and(|hs| hs.iter().any(ours))
            });
            if !present {
                list.push(hook.entry());
            }
        }
    } else if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        for hook in HOOKS {
            let ours = |h: &Value| h["command"].as_str().is_some_and(|c| c.contains(hook.mark));
            if let Some(list) = hooks.get_mut(hook.event).and_then(Value::as_array_mut) {
                for entry in list.iter_mut() {
                    if let Some(hs) = entry.get_mut("hooks").and_then(Value::as_array_mut) {
                        hs.retain(|h| !ours(h));
                    }
                }
                list.retain(|entry| entry["hooks"].as_array().is_none_or(|hs| !hs.is_empty()));
                if list.is_empty() {
                    hooks.remove(hook.event);
                }
            }
        }
        if hooks.is_empty() {
            root.remove("hooks");
        }
    }
    let after = json_text(before.as_deref(), &old, &new);
    Ok(FileEdit {
        tool: Tool::Claude,
        path,
        before,
        after,
    })
}

/// A file symgraph owns outright: written whole, or removed.
fn owned(tool: Tool, path: PathBuf, content: &str, install: bool) -> Result<FileEdit> {
    let before = read(&path)?;
    let after = install.then(|| content.to_string());
    Ok(FileEdit {
        tool,
        path,
        before,
        after,
    })
}

/// `~/.codex/config.toml`: `[mcp_servers.symgraph]` set or removed, the rest
/// of the file (comments included) kept as written.
fn codex_config(path: PathBuf, install: bool) -> Result<FileEdit> {
    let before = read(&path)?;
    let mut doc: toml_edit::DocumentMut = before.as_deref().unwrap_or("").parse().map_err(|e| {
        anyhow!(
            "{}: not valid TOML ({e}); symgraph leaves it alone",
            path.display()
        )
    })?;
    let has = doc
        .get("mcp_servers")
        .and_then(|s| s.get("symgraph"))
        .and_then(|c| c.get("command"))
        .and_then(|c| c.as_str())
        == Some("symgraph");
    let after = if install {
        if has {
            before.clone()
        } else {
            if doc.get("mcp_servers").is_none() {
                let mut servers = toml_edit::Table::new();
                servers.set_implicit(true);
                doc.insert("mcp_servers", toml_edit::Item::Table(servers));
            }
            let mut entry = toml_edit::Table::new();
            entry.insert("command", toml_edit::value("symgraph"));
            let mut args = toml_edit::Array::new();
            args.push("serve");
            entry.insert("args", toml_edit::value(args));
            doc["mcp_servers"]["symgraph"] = toml_edit::Item::Table(entry);
            Some(doc.to_string())
        }
    } else {
        let removed = doc
            .get_mut("mcp_servers")
            .and_then(|s| s.as_table_like_mut())
            .and_then(|t| t.remove("symgraph"))
            .is_some();
        if removed {
            if doc
                .get("mcp_servers")
                .and_then(|s| s.as_table_like())
                .is_some_and(toml_edit::TableLike::is_empty)
            {
                doc.remove("mcp_servers");
            }
            let text = doc.to_string();
            (!text.trim().is_empty()).then_some(text)
        } else {
            before.clone()
        }
    };
    Ok(FileEdit {
        tool: Tool::Codex,
        path,
        before,
        after,
    })
}

/// The line range (inclusive) of the managed block `name`, if present:
/// `<!-- name:begin … -->` through `<!-- name:end -->`, colab's markers.
fn block_range(lines: &[&str], name: &str) -> Option<(usize, usize)> {
    let begin = format!("<!-- {name}:begin");
    let end = format!("<!-- {name}:end -->");
    let b = lines
        .iter()
        .position(|l| l.trim_start().starts_with(&begin))?;
    let e = lines[b..].iter().position(|l| l.trim() == end)? + b;
    Some((b, e))
}

/// `text` with the block `name` holding `content` (`Some`), or without it (`None`).
fn with_block(text: &str, name: &str, content: Option<&str>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let block = content.map(|c| format!("<!-- {name}:begin -->\n{c}\n<!-- {name}:end -->"));
    let mut out = match (block_range(&lines, name), &block) {
        (Some((b, e)), Some(block)) => {
            let mut parts: Vec<String> = lines[..b].iter().map(|l| l.to_string()).collect();
            parts.push(block.clone());
            parts.extend(lines[e + 1..].iter().map(|l| l.to_string()));
            parts.join("\n")
        }
        (Some((b, e)), None) => {
            let mut parts: Vec<&str> = lines[..b].to_vec();
            // A block between two blank lines leaves one, not two.
            let blank_before = parts.last().is_some_and(|l| l.trim().is_empty());
            let skip =
                usize::from(blank_before && lines.get(e + 1).is_some_and(|l| l.trim().is_empty()));
            parts.extend(&lines[e + 1 + skip..]);
            parts.join("\n")
        }
        (None, Some(block)) if text.trim().is_empty() => block.clone(),
        (None, Some(block)) => format!("{}\n\n{block}", text.trim_end()),
        (None, None) => return text.to_string(),
    };
    // One trailing newline, however the block's removal left the end.
    out = out.trim_end().to_string();
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// `AGENTS.md`: the managed block `symgraph`.
fn agents_md(path: PathBuf, install: bool) -> Result<FileEdit> {
    let before = read(&path)?;
    let text = before.clone().unwrap_or_default();
    let out = with_block(&text, BLOCK, install.then_some(AGENTS_BLOCK));
    let after = if out == text {
        before.clone()
    } else if out.trim().is_empty() {
        None
    } else {
        Some(out)
    };
    Ok(FileEdit {
        tool: Tool::Codex,
        path,
        before,
        after,
    })
}

/// Every `program` on `PATH`, in the order the shell would find them.
fn on_path_all(program: &str) -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(program))
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default()
}

fn on_path(program: &str) -> bool {
    !on_path_all(program).is_empty()
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME is not set, so user configuration cannot be found"))
}

/// Claude Code's user config: `$CLAUDE_CONFIG_DIR/.claude.json`, else `~/.claude.json`.
fn claude_user_config(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map_or_else(|| home.to_path_buf(), PathBuf::from)
        .join(".claude.json")
}

/// Claude Code's user directory: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
fn claude_user_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(|| home.join(".claude"), PathBuf::from)
}

/// The user-scope MCP server, added or removed with `claude mcp`, judged by
/// what `~/.claude.json` already holds.
fn claude_user_mcp(config: &Path, install: bool) -> Result<CommandStep> {
    let text = read(config)?;
    let doc = parse_json(config, text.as_deref())?;
    let entry = &doc["mcpServers"]["symgraph"];
    let ours = is_ours(entry);
    let (argv, status) = match (install, entry.is_null(), ours) {
        (true, _, true) | (false, true, _) => (None, "unchanged"),
        // Someone else's `symgraph` entry: replace it, as `.mcp.json` does.
        (true, false, false) => (
            Some([CLAUDE_MCP_REMOVE, &["&&"], CLAUDE_MCP_ADD].concat()),
            "updated",
        ),
        (true, true, _) => (Some(CLAUDE_MCP_ADD.to_vec()), "created"),
        (false, false, _) => (Some(CLAUDE_MCP_REMOVE.to_vec()), "removed"),
    };
    Ok(CommandStep {
        tool: Tool::Claude,
        what: "user MCP server `symgraph`",
        argv,
        status,
    })
}

/// Run a step's command(s), `&&`-separated; a failure names the command.
fn run_step(step: &CommandStep) -> Result<()> {
    let Some(argv) = &step.argv else {
        return Ok(());
    };
    for cmd in argv.split(|a| *a == "&&") {
        let shown = cmd.join(" ");
        let out = std::process::Command::new(cmd[0])
            .args(&cmd[1..])
            .output()
            .with_context(|| format!("could not run `{shown}`; is `{}` on PATH?", cmd[0]))?;
        if !out.status.success() {
            bail!(
                "`{shown}` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }
    Ok(())
}

/// The tools asked for, else those found: on `PATH`, or with their directory
/// in the project or the home directory.
fn tools(asked: &[Tool], project: &Path) -> Result<Vec<Tool>> {
    if !asked.is_empty() {
        return Ok(asked.to_vec());
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let found: Vec<Tool> = [
        (
            on_path("claude") || project.join(".claude").is_dir(),
            Tool::Claude,
        ),
        (
            on_path("cursor") || project.join(".cursor").is_dir() || home.join(".cursor").is_dir(),
            Tool::Cursor,
        ),
        (
            on_path("codex") || home.join(".codex").is_dir(),
            Tool::Codex,
        ),
    ]
    .into_iter()
    .filter_map(|(on, tool)| on.then_some(tool))
    .collect();
    if found.is_empty() {
        bail!(
            "no agent found (claude, cursor or codex on PATH, or their directories); name one with --claude, --cursor or --codex"
        );
    }
    Ok(found)
}

/// The Cursor rule: the skill's body under Cursor's front matter.
fn cursor_rule() -> String {
    let skill = SKILL[0].1;
    let body = skill.splitn(3, "---").nth(2).unwrap_or(skill).trim_start();
    format!(
        "---\ndescription: Symbol-level code questions with symgraph (definitions, callers, impact, text search by declaration); use instead of grep\nalwaysApply: false\n---\n\n{body}"
    )
}

/// The files to change and the commands to run.
fn plan(
    tools: &[Tool],
    o: &Options,
    base: &Path,
    install: bool,
) -> Result<(Vec<FileEdit>, Vec<CommandStep>)> {
    let hook = !o.no_hook || !install;
    let mut edits = Vec::new();
    let mut commands = Vec::new();
    for &tool in tools {
        match (tool, o.user) {
            (Tool::Claude, false) => {
                edits.push(mcp_json(tool, base.join(".mcp.json"), install)?);
                if hook {
                    edits.push(claude_settings(
                        base.join(".claude/settings.json"),
                        install,
                        HOOKS,
                    )?);
                }
                for (rel, content) in SKILL {
                    let path = base.join(".claude/skills/symgraph").join(rel);
                    edits.push(owned(tool, path, content, install)?);
                }
            }
            (Tool::Claude, true) => {
                commands.push(claude_user_mcp(&claude_user_config(base), install)?);
                if hook {
                    edits.push(claude_settings(
                        claude_user_dir(base).join("settings.json"),
                        install,
                        HOOKS,
                    )?);
                }
                for (rel, content) in SKILL {
                    let path = claude_user_dir(base).join("skills/symgraph").join(rel);
                    edits.push(owned(tool, path, content, install)?);
                }
            }
            (Tool::Cursor, false) => {
                edits.push(mcp_json(tool, base.join(".cursor/mcp.json"), install)?);
                edits.push(owned(
                    tool,
                    base.join(".cursor/rules/symgraph.mdc"),
                    &cursor_rule(),
                    install,
                )?);
            }
            // Cursor keeps user rules in its settings, not files: only the MCP server is user-wide.
            (Tool::Cursor, true) => {
                edits.push(mcp_json(tool, base.join(".cursor/mcp.json"), install)?)
            }
            (Tool::Codex, false) => {
                edits.push(codex_config(home()?.join(".codex/config.toml"), install)?);
                edits.push(agents_md(base.join("AGENTS.md"), install)?);
            }
            (Tool::Codex, true) => {
                edits.push(codex_config(base.join(".codex/config.toml"), install)?);
                edits.push(agents_md(base.join(".codex/AGENTS.md"), install)?);
            }
        }
    }
    Ok((edits, commands))
}

/// Write each changed file, or remove it and the directories above it left
/// empty, up to `stop` (the project and home directories).
fn apply_within(edits: &[FileEdit], stop: &[PathBuf]) -> Result<()> {
    for e in edits.iter().filter(|e| e.changes()) {
        match &e.after {
            Some(text) => {
                if let Some(parent) = e.path.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("creating {}", parent.display()))?;
                }
                std::fs::write(&e.path, text)
                    .with_context(|| format!("writing {}", e.path.display()))?;
            }
            None => {
                std::fs::remove_file(&e.path)
                    .with_context(|| format!("removing {}", e.path.display()))?;
                // `remove_dir` only removes an empty directory.
                let mut dir = e.path.parent();
                while let Some(d) = dir {
                    if stop.iter().any(|s| s == d) || std::fs::remove_dir(d).is_err() {
                        break;
                    }
                    dir = d.parent();
                }
            }
        }
    }
    Ok(())
}

fn status(e: &FileEdit) -> &'static str {
    match (&e.before, &e.after) {
        (b, a) if b == a => "unchanged",
        (None, Some(_)) => "created",
        (Some(_), None) => "removed",
        _ => "updated",
    }
}

/// An install plan's status, read as what is installed now.
fn installed(status: &str) -> &'static str {
    match status {
        "unchanged" => "installed",
        "created" => "missing",
        _ => "differs",
    }
}

fn unified_diff(path: &Path, before: &str, after: &str) -> String {
    let display = path.display();
    similar::TextDiff::from_lines(before, after)
        .unified_diff()
        .header(&format!("a/{display}"), &format!("b/{display}"))
        .to_string()
}

/// Which `symgraph` the agents will run, and whether it is this one.
struct BinaryCheck {
    this: Option<PathBuf>,
    on_path: Vec<PathBuf>,
}

impl BinaryCheck {
    fn new() -> Self {
        let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        BinaryCheck {
            this: std::env::current_exe().ok().map(|p| canon(&p)),
            on_path: on_path_all("symgraph").iter().map(|p| canon(p)).collect(),
        }
    }

    /// A warning when the agents would run another binary, or none.
    fn warning(&self) -> Option<String> {
        let first = self.on_path.first();
        match (first, &self.this) {
            (None, _) => {
                Some("`symgraph` is not on PATH: the hook and MCP server will not start".into())
            }
            (Some(first), Some(this)) if first != this => Some(format!(
                "the first `symgraph` on PATH is {}, not this binary ({}): agents will run that one",
                first.display(),
                this.display()
            )),
            _ => None,
        }
    }

    /// The version of the first `symgraph` on PATH, the one agents will run:
    /// this build's own when it is this binary, else what `--version` prints.
    /// It shows a stale build that the path alone does not (a `cargo install`
    /// from last week), since an install writes the skill embedded in the
    /// binary that runs it.
    fn on_path_version(&self) -> Option<String> {
        let first = self.on_path.first()?;
        if self.this.as_ref() == Some(first) {
            return Some(crate::build_version());
        }
        let out = std::process::Command::new(first)
            .arg("--version")
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let version = text.trim().strip_prefix("symgraph ")?.trim();
        (!version.is_empty()).then(|| version.to_string())
    }

    fn json(&self) -> Value {
        json!({
            "this": self.this,
            "this_version": crate::build_version(),
            "on_path": self.on_path,
            "on_path_version": self.on_path_version(),
            "warning": self.warning(),
        })
    }
}

/// Ask once on the terminal; anything but y/yes is no.
fn confirm(question: &str) -> bool {
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok()
        && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Run `agent`; returns the process exit code.
pub fn run(o: &Options) -> Result<i32> {
    let dir = if o.user { home()? } else { o.project.clone() };
    let base = dir
        .canonicalize()
        .with_context(|| format!("no such directory: {}", dir.display()))?;
    let tools = tools(&o.tools, &base)?;
    let install = o.action != Action::Uninstall;
    let (edits, commands) = plan(&tools, o, &base, install)?;
    let binary = BinaryCheck::new();
    // Project paths relative to the project; anything under the home
    // directory (all of user scope, Codex's config in project scope) as `~/…`.
    let home_dir = home().ok().and_then(|h| h.canonicalize().ok());
    let shown = |p: &Path| match (p.strip_prefix(&base), &home_dir) {
        (Ok(rel), _) if !o.user => rel.to_path_buf(),
        (_, Some(h)) if p.starts_with(h) => Path::new("~").join(p.strip_prefix(h).unwrap_or(p)),
        _ => p.to_path_buf(),
    };

    if o.action == Action::Status {
        return report_status(o, &edits, &commands, &binary, &shown);
    }

    let pending = edits.iter().any(FileEdit::changes) || commands.iter().any(|c| c.argv.is_some());
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    // Show diffs whenever the reader decides on them: a dry run, or a question.
    let show_diffs = o.dry_run || (pending && !o.yes);
    let decision = if !pending || o.dry_run {
        Decision::Skip
    } else if o.yes
        || (interactive && !o.json && {
            print!(
                "{}",
                human(o, &tools, &edits, &commands, true, &shown, install)
            );
            let _ = std::io::stdout().flush();
            confirm(&format!(
                "{} these changes?",
                if install { "Make" } else { "Undo" }
            ))
        })
    {
        Decision::Write
    } else if interactive && !o.json {
        Decision::Declined
    } else {
        Decision::NeedsYes
    };

    if decision == Decision::Write {
        let mut stop = vec![base.clone()];
        stop.extend(home().ok().and_then(|h| h.canonicalize().ok()));
        if let Some(claude) = std::env::var_os("CLAUDE_CONFIG_DIR") {
            stop.push(PathBuf::from(claude));
        }
        for step in &commands {
            run_step(step)?;
        }
        apply_within(&edits, &stop)?;
    }

    let mut out = std::io::stdout().lock();
    if o.json {
        let files: Vec<Value> = edits
            .iter()
            .map(|e| json!({"tool": e.tool.name(), "path": shown(&e.path), "status": status(e)}))
            .collect();
        let cmds: Vec<Value> = commands
            .iter()
            .map(|c| json!({"tool": c.tool.name(), "what": c.what, "status": c.status, "command": c.argv.as_ref().map(|a| a.join(" "))}))
            .collect();
        let doc = json!({
            "action": if install { "install" } else { "uninstall" },
            "scope": if o.user { "user" } else { "project" },
            "dry_run": o.dry_run,
            "written": decision == Decision::Write,
            "files": files,
            "commands": cmds,
            "binary": binary.json(),
        });
        writeln!(out, "{doc}")?;
    } else {
        // An interactive run already printed the plan before asking.
        let asked = decision == Decision::Write && !o.yes || decision == Decision::Declined;
        if !asked {
            write!(
                out,
                "{}",
                human(o, &tools, &edits, &commands, show_diffs, &shown, install)
            )?;
        }
        let note = match decision {
            Decision::Skip if o.dry_run => Some("dry run: nothing written".to_string()),
            Decision::Skip => Some("already as asked: nothing to do".to_string()),
            Decision::Declined => Some("nothing written".to_string()),
            Decision::NeedsYes => {
                Some("nothing written: not a terminal, so rerun with --yes to apply".to_string())
            }
            Decision::Write => Some(
                "done. Restart running agent sessions: they keep the MCP server they started with"
                    .to_string(),
            ),
        };
        if let Some(note) = note {
            writeln!(out, "{note}")?;
        }
        if install && let Some(warning) = binary.warning() {
            writeln!(out, "warning: {warning}")?;
        }
    }
    Ok(match decision {
        Decision::NeedsYes => 2,
        _ => 0,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    /// Nothing to write, or a dry run.
    Skip,
    Write,
    /// Asked on the terminal, and told no.
    Declined,
    /// No terminal to ask on, and no `--yes`.
    NeedsYes,
}

/// The plan, a line per change, with diffs when `diffs`.
fn human(
    o: &Options,
    tools: &[Tool],
    edits: &[FileEdit],
    commands: &[CommandStep],
    diffs: bool,
    shown: &dyn Fn(&Path) -> PathBuf,
    install: bool,
) -> String {
    let mut text = String::new();
    for c in commands {
        let _ = write!(text, "{:<7} {:<10} {}", c.tool.name(), c.status, c.what);
        match &c.argv {
            Some(argv) => {
                let _ = writeln!(text, " (`{}`)", argv.join(" "));
            }
            None => text.push('\n'),
        }
    }
    for e in edits {
        let _ = writeln!(
            text,
            "{:<7} {:<10} {}",
            e.tool.name(),
            status(e),
            shown(&e.path).display()
        );
        if diffs && e.changes() {
            text.push_str(&unified_diff(
                &shown(&e.path),
                e.before.as_deref().unwrap_or(""),
                e.after.as_deref().unwrap_or(""),
            ));
        }
    }
    if install && !o.user && tools.contains(&Tool::Claude) {
        text.push_str("For every project instead: symgraph agent install --user\n");
    }
    text
}

fn report_status(
    o: &Options,
    edits: &[FileEdit],
    commands: &[CommandStep],
    binary: &BinaryCheck,
    shown: &dyn Fn(&Path) -> PathBuf,
) -> Result<i32> {
    let mut out = std::io::stdout().lock();
    if o.json {
        let files: Vec<Value> = edits
            .iter()
            .map(|e| json!({"tool": e.tool.name(), "path": shown(&e.path), "state": installed(status(e))}))
            .collect();
        let cmds: Vec<Value> = commands
            .iter()
            .map(|c| json!({"tool": c.tool.name(), "what": c.what, "state": installed(c.status)}))
            .collect();
        let doc = json!({
            "scope": if o.user { "user" } else { "project" },
            "files": files,
            "commands": cmds,
            "binary": binary.json(),
        });
        writeln!(out, "{doc}")?;
        return Ok(0);
    }
    for c in commands {
        writeln!(
            out,
            "{:<7} {:<10} {}",
            c.tool.name(),
            installed(c.status),
            c.what
        )?;
    }
    for e in edits {
        writeln!(
            out,
            "{:<7} {:<10} {}",
            e.tool.name(),
            installed(status(e)),
            shown(&e.path).display()
        )?;
    }
    match binary.on_path.split_first() {
        Some((first, rest)) => {
            match binary.on_path_version() {
                Some(version) => {
                    writeln!(out, "symgraph on PATH: {} ({version})", first.display())?
                }
                None => writeln!(out, "symgraph on PATH: {}", first.display())?,
            }
            for other in rest {
                writeln!(out, "  shadowed: {}", other.display())?;
            }
        }
        None => writeln!(out, "symgraph on PATH: none")?,
    }
    if let Some(warning) = binary.warning() {
        writeln!(out, "warning: {warning}")?;
    }
    Ok(0)
}

/// Parse `agent <install|uninstall|status> [flags]` from the arguments after `agent`.
pub fn parse(args: &[String], json: bool) -> Result<Options> {
    let action = match args.first().map(String::as_str) {
        Some("install") => Action::Install,
        Some("uninstall") => Action::Uninstall,
        Some("status") => Action::Status,
        other => bail!(
            "agent: expected install, uninstall or status{}",
            other.map(|o| format!(", not `{o}`")).unwrap_or_default()
        ),
    };
    let mut o = Options {
        action,
        tools: Vec::new(),
        no_hook: false,
        project: PathBuf::from("."),
        user: false,
        dry_run: false,
        yes: false,
        json,
    };
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--claude" => o.tools.push(Tool::Claude),
            "--cursor" => o.tools.push(Tool::Cursor),
            "--codex" => o.tools.push(Tool::Codex),
            "--no-hook" => o.no_hook = true,
            "--user" => o.user = true,
            "--dry-run" => o.dry_run = true,
            "--yes" | "-y" => o.yes = true,
            "-C" | "--change-dir" => {
                o.project = PathBuf::from(
                    rest.next()
                        .ok_or_else(|| anyhow!("{a} needs a directory"))?,
                );
            }
            other => bail!("agent: unknown option `{other}`"),
        }
    }
    if o.user && o.project != Path::new(".") {
        bail!("agent: --user and -C name different scopes; give one");
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(edits: &[FileEdit]) -> Result<()> {
        apply_within(edits, &[])
    }

    #[test]
    fn test_settings_hook_is_added_once_and_removed_alone() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        let theirs = "{\n  \"hooks\": {\n    \"PreToolUse\": [\n      {\"matcher\": \"Bash\", \"hooks\": [{\"type\": \"command\", \"command\": \"mine\"}]}\n    ]\n  },\n  \"model\": \"x\"\n}\n";
        std::fs::write(&settings, theirs).unwrap();
        apply(&[claude_settings(settings.clone(), true, HOOKS).unwrap()]).unwrap();
        assert_eq!(
            status(&claude_settings(settings.clone(), true, HOOKS).unwrap()),
            "unchanged"
        );
        let installed: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        let pre = installed["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2, "theirs kept, ours added");
        assert_eq!(pre[1]["matcher"], "Read");
        assert_eq!(pre[1]["hooks"][0]["command"], PRE_READ.command);
        apply(&[claude_settings(settings.clone(), false, HOOKS).unwrap()]).unwrap();
        let back: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            back,
            serde_json::from_str::<Value>(theirs).unwrap(),
            "their hook and keys stay"
        );
        std::fs::write(&settings, "{ nope").unwrap();
        let err = claude_settings(settings, true, HOOKS)
            .unwrap_err()
            .to_string();
        assert!(err.contains("not valid JSON"), "{err}");
    }

    #[test]
    fn test_mcp_json_keeps_an_existing_symgraph_serve_entry_and_removes_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = dir.path().join(".mcp.json");
        // An entry that already runs `symgraph serve`, with the user's extras, is left alone.
        let theirs = "{\"mcpServers\": {\"symgraph\": {\"type\": \"stdio\", \"command\": \"symgraph\", \"args\": [\"serve\"], \"env\": {}}}}";
        std::fs::write(&mcp, theirs).unwrap();
        assert_eq!(
            status(&mcp_json(Tool::Claude, mcp.clone(), true).unwrap()),
            "unchanged"
        );
        // A different one (a dev `cargo run`) is replaced.
        std::fs::write(
            &mcp,
            "{\"mcpServers\": {\"symgraph\": {\"command\": \"cargo\", \"args\": [\"run\"]}}}",
        )
        .unwrap();
        assert_eq!(
            status(&mcp_json(Tool::Claude, mcp.clone(), true).unwrap()),
            "updated"
        );
        // A file install created goes again with uninstall.
        std::fs::remove_file(&mcp).unwrap();
        apply(&[mcp_json(Tool::Claude, mcp.clone(), true).unwrap()]).unwrap();
        assert!(mcp.exists());
        apply(&[mcp_json(Tool::Claude, mcp.clone(), false).unwrap()]).unwrap();
        assert!(!mcp.exists());
    }

    #[test]
    fn test_codex_config_and_agents_md_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let theirs = "# mine\nmodel = \"o4\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";
        std::fs::write(&config, theirs).unwrap();
        apply(&[codex_config(config.clone(), true).unwrap()]).unwrap();
        assert!(
            std::fs::read_to_string(&config)
                .unwrap()
                .contains("[mcp_servers.symgraph]")
        );
        assert_eq!(
            status(&codex_config(config.clone(), true).unwrap()),
            "unchanged"
        );
        apply(&[codex_config(config.clone(), false).unwrap()]).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), theirs);

        let agents = dir.path().join("AGENTS.md");
        let notes = "# Notes\n\nOurs.\n";
        std::fs::write(&agents, notes).unwrap();
        apply(&[agents_md(agents.clone(), true).unwrap()]).unwrap();
        let text = std::fs::read_to_string(&agents).unwrap();
        assert!(
            text.contains("<!-- symgraph:begin -->") && text.contains("symgraph grep"),
            "{text}"
        );
        assert_eq!(
            status(&agents_md(agents.clone(), true).unwrap()),
            "unchanged"
        );
        apply(&[agents_md(agents.clone(), false).unwrap()]).unwrap();
        assert_eq!(std::fs::read_to_string(&agents).unwrap(), notes);
    }

    #[test]
    fn test_block_replaces_in_place_and_reads_colabs_marker_with_a_note() {
        let text =
            "# A\n\n<!-- symgraph:begin — managed -->\nold\n<!-- symgraph:end -->\n\nAfter.\n";
        assert_eq!(
            with_block(text, "symgraph", Some("new")),
            "# A\n\n<!-- symgraph:begin -->\nnew\n<!-- symgraph:end -->\n\nAfter.\n"
        );
        assert_eq!(with_block(text, "symgraph", None), "# A\n\nAfter.\n");
        assert_eq!(
            with_block("", "symgraph", Some("x")),
            "<!-- symgraph:begin -->\nx\n<!-- symgraph:end -->\n"
        );
        assert_eq!(with_block("keep\n", "other", None), "keep\n");
    }

    #[test]
    fn test_parse_reads_flags_and_rejects_mixed_scopes() {
        let args = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let o = parse(&args("install --user --claude --dry-run --yes"), false).unwrap();
        assert_eq!(
            (o.action, o.user, o.dry_run, o.yes),
            (Action::Install, true, true, true)
        );
        assert_eq!(o.tools, [Tool::Claude]);
        assert!(parse(&args("install --user -C x"), false).is_err());
        assert!(parse(&args("frobnicate"), false).is_err());
        assert!(parse(&args("status --bogus"), false).is_err());
    }
}
