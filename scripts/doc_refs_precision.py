#!/usr/bin/env python3
"""Measure how reliably inline code spans in Markdown resolve to indexed code.

A prototype for "doc -> code references" in symgraph. It reads a repository's
existing symgraph index (SQLite, located with `symgraph where`), extracts every
inline code span and relative link from the repository's Markdown, classifies
each by shape, and tries to resolve it against the index the way an extractor
would. It reports:

  * the share of spans that are symbol- or path-shaped at all,
  * how many of those resolve uniquely, ambiguously, by name only, or not at all,
  * for unresolved symbol-shaped spans, whether the token still appears in the
    code text (an external API or unindexed name) or nowhere (a dangling
    candidate), and optionally whether it ever existed in git history,

and writes a stratified sample (CSV) for hand-labelling precision.

Usage:
    doc_refs_precision.py REPO [REPO...] [--out DIR] [--sample N] [--history] [--labels FILE]

--labels scores the sample against hand labels: a JSON map from
"repo|doc|line|span" to {"label": ..., "drawn_for": "strata" | "rule"}.
Unlabelled sample rows are counted; add labels for them and re-run.
doc_refs_precision.labels.json holds the labels from the first study
(symgraph, colab, oraios/serena, charmbracelet/crush, openai/codex).

Standard library only. The repository must already be indexed (`symgraph index REPO`).
"""

from __future__ import annotations

import argparse
import collections
import csv
import json
import os
import hashlib
import re
import sqlite3
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

SKIP_DIRS = {".git", "node_modules", "vendor", "target", "dist", "build", ".venv", "venv", "__pycache__"}

CODE_EXTS = {
    "rs", "go", "py", "pyi", "ts", "tsx", "js", "jsx", "mjs", "cjs", "java", "kt", "kts", "scala",
    "groovy", "rb", "c", "h", "cc", "cpp", "hpp", "cs", "sh", "bash", "zsh", "swift", "php", "lua",
    "ml", "mli",
}
FILE_EXTS = CODE_EXTS | {
    "md", "toml", "yaml", "yml", "json", "jsonc", "lock", "txt", "sql", "html", "css", "proto",
    "xml", "gradle", "cfg", "ini", "env", "mk", "ps1", "svg", "png", "csv",
}

IDENT = r"[A-Za-z_][A-Za-z0-9_]*"
RE_IDENT = re.compile(rf"^{IDENT}$")
RE_QUALIFIED = re.compile(rf"^{IDENT}(?:(?:::|\.|#){IDENT})+$")
RE_CALL_SUFFIX = re.compile(r"\((?:[^()]|\([^()]*\))*\)$")
RE_GENERICS = re.compile(r"<[^<>]*(?:<[^<>]*>[^<>]*)*>")
RE_PATH_SUFFIX = re.compile(r"(?::\d+(?:[-:]\d+)?|#L\d+(?:-L?\d+)?)$")
RE_LINK = re.compile(r"(?<!!)\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
RE_WORD = re.compile(IDENT)

# Kinds that are real declarations an author would mean by a name.
DECL_KINDS_EXCLUDE = {"file", "import"}


# --------------------------------------------------------------------------- extraction

@dataclass
class Span:
    doc: str
    line: int
    heading: str
    text: str
    source: str  # "code" (inline code span) or "link"
    context: str


def doc_category(rel: str) -> str:
    base = os.path.basename(rel).lower()
    if base in {"agents.md", "claude.md", "gemini.md", "crush.md"} or base == "skill.md" or "/.claude/" in f"/{rel}":
        return "agent-instructions"
    if base.startswith("changelog") or base.startswith("history") or "/changes/" in f"/{rel}":
        return "changelog"
    # Plans, logs and reviews record the code as it was: an old name there is
    # history, not drift.
    if re.search(r"plan|log|milestone|review|roadmap|retro|postmortem", base):
        return "historical"
    if "/adr/" in f"/{rel}" or "decision" in rel.lower():
        return "adr"
    if base.startswith("readme"):
        return "readme"
    return "docs"


def iter_markdown(repo: Path):
    for dirpath, dirnames, filenames in os.walk(repo):
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        for fn in filenames:
            if fn.lower().endswith(".md"):
                yield Path(dirpath) / fn


def extract_spans(path: Path, repo: Path) -> list[Span]:
    rel = str(path.relative_to(repo))
    try:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return []
    spans: list[Span] = []
    heading = ""
    fence: str | None = None
    in_front = bool(lines) and lines[0].strip() == "---"
    in_comment = False
    for i, raw in enumerate(lines, 1):
        stripped = raw.strip()
        if in_front:
            if i > 1 and stripped in ("---", "..."):
                in_front = False
            continue
        if fence is not None:
            if stripped.startswith(fence[0] * len(fence)) and set(stripped) <= {fence[0]}:
                fence = None
            continue
        m = re.match(r"^(`{3,}|~{3,})", stripped)
        if m:
            fence = m.group(1)
            continue
        if in_comment:
            if "-->" in raw:
                in_comment = False
            continue
        if "<!--" in raw and "-->" not in raw.split("<!--", 1)[1]:
            in_comment = True
        hm = re.match(r"^(#{1,6})\s+(.*?)\s*#*\s*$", raw)
        if hm:
            heading = hm.group(2)
        # Inline code spans: a run of n backticks closed by a run of exactly n.
        j = 0
        code_ranges = []
        while j < len(raw):
            if raw[j] == "`":
                k = j
                while k < len(raw) and raw[k] == "`":
                    k += 1
                tick = raw[j:k]
                close = re.search(rf"(?<!`){tick}(?!`)", raw[k:])
                if close:
                    body = raw[k:k + close.start()]
                    if len(body) >= 2 and body[0] == " " and body[-1] == " " and body.strip():
                        body = body[1:-1]
                    if body.strip():
                        spans.append(Span(rel, i, heading, body, "code", stripped[:200]))
                    end = k + close.end()
                    code_ranges.append((j, end))
                    j = end
                    continue
                j = k
                continue
            j += 1
        for lm in RE_LINK.finditer(raw):
            if any(a <= lm.start() < b for a, b in code_ranges):
                continue
            target = lm.group(1)
            if re.match(r"^[a-z][a-z0-9+.-]*:", target, re.I) or target.startswith("#"):
                continue
            spans.append(Span(rel, i, heading, target, "link", stripped[:200]))
    return spans


# --------------------------------------------------------------------------- classification

def classify(text: str, source: str) -> tuple[str, str]:
    """Return (shape, normalised token)."""
    t = text.strip()
    if source == "link":
        return "path", t.split("#", 1)[0] if not re.search(r"#L\d", t) else RE_PATH_SUFFIX.sub("", t)
    if " " in t or "\t" in t:
        return "other", t
    if t.startswith("-") or t.startswith("$") or t.startswith("@") and "/" in t:
        return "other", t
    # Bare extensions (`.ts`) and absolute or home paths (`/proc`, `~/.config`) are
    # not references into the repository.
    if re.match(r"^\.\w+$", t) or t.startswith(("/", "~")):
        return "other", t
    # Paths: contain a slash or end in a known file extension.
    p = RE_PATH_SUFFIX.sub("", t)
    ext = p.rsplit(".", 1)[-1].lower() if "." in p else ""
    if ("/" in p and re.match(r"^[\w./~@+-]+$", p)) or (ext in FILE_EXTS and re.match(r"^[\w./~@+-]+$", p)):
        return "path", p.rstrip("/")
    # Strip trailing call parens, generics, macro bangs, leading & or *.
    s = t.lstrip("&*")
    called = False
    if RE_CALL_SUFFIX.search(s):
        s = RE_CALL_SUFFIX.sub("", s)
        called = True
    s = RE_GENERICS.sub("", s).rstrip("!?")
    if RE_QUALIFIED.match(s):
        return "qualified", s
    if RE_IDENT.match(s):
        if called:
            return "call", s
        if "_" in s.strip("_") and s.upper() == s:
            return "ident:UPPER", s
        if "_" in s.strip("_"):
            return "ident:snake", s
        if re.match(r"^[A-Z][a-z0-9]+[A-Z]", s) or re.match(r"^[a-z]+[A-Z]", s):
            return "ident:camel", s
        if re.match(r"^[A-Z][a-z0-9]+$", s):
            return "ident:Capword", s
        return "ident:word", s
    return "other", t


# --------------------------------------------------------------------------- index

class Index:
    def __init__(self, repo: Path):
        out = subprocess.run(["symgraph", "where", str(repo)], capture_output=True, text=True).stdout
        m = re.search(r"Index path:\s+(\S+)", out)
        if not m or not Path(m.group(1)).exists():
            sys.exit(f"{repo}: no symgraph index (run `symgraph index {repo}`)")
        self.db = sqlite3.connect(f"file:{m.group(1)}?mode=ro", uri=True)
        self.repo = repo
        self._lines: dict[str, list[str]] = {}
        self.by_name: dict[str, list[tuple]] = collections.defaultdict(list)
        parent: dict[int, str] = {}
        for src_name, tgt in self.db.execute(
            "select s.name, e.target_id from edges e join nodes s on s.id = e.source_id where e.kind = 'contains'"
        ):
            parent[tgt] = src_name
        for nid, kind, name, qn, fp, sl, is_test in self.db.execute(
            "select id, kind, name, qualified_name, file_path, start_line, is_test from nodes"
        ):
            if kind in DECL_KINDS_EXCLUDE:
                continue
            self.by_name[name].append((kind, name, qn or name, fp, sl, bool(is_test), parent.get(nid, "")))
        tracked = subprocess.run(["git", "-C", str(repo), "ls-files"], capture_output=True, text=True).stdout
        self.files = set(tracked.splitlines())
        self.by_basename: dict[str, list[str]] = collections.defaultdict(list)
        self.dirs: set[str] = set()
        for f in self.files:
            self.by_basename[os.path.basename(f)].append(f)
            parts = f.split("/")[:-1]
            for k in range(1, len(parts) + 1):
                self.dirs.add("/".join(parts[:k]))
        for d in self.dirs:
            self.by_basename[os.path.basename(d)].append(d)
        # Every word that appears in tracked code text: distinguishes "external
        # API used in code" from "appears nowhere".
        self.code_words: set[str] = set()
        for f in self.files:
            if f.rsplit(".", 1)[-1].lower() in CODE_EXTS:
                try:
                    self.code_words.update(RE_WORD.findall((repo / f).read_text(encoding="utf-8", errors="ignore")))
                except OSError:
                    pass

    def impl_owner(self, c: tuple) -> str:
        """Simulate the owner type the index does not record for Rust methods:
        the type named by the nearest enclosing `impl` above the method."""
        kind, _n, _qn, fp, sl, _t, _p = c
        if kind not in ("function", "method") or not fp.endswith((".rs", ".go")):
            return ""
        if fp not in self._lines:
            try:
                self._lines[fp] = (self.repo / fp).read_text(encoding="utf-8", errors="ignore").splitlines()
            except OSError:
                self._lines[fp] = []
        lines = self._lines[fp]
        if fp.endswith(".go"):
            # Go: the receiver type is on the declaration line, `func (r *T) Name(`.
            if 0 < sl <= len(lines):
                m = re.match(r"^\s*func\s*\(\s*\w*\s*\*?\s*(\w+)", lines[sl - 1])
                return m.group(1) if m else ""
            return ""
        for line in reversed(lines[: max(sl - 1, 0)]):
            m = re.match(r"^\s*impl\b(?:<[^>]*>)?\s*(?:([\w:]+)(?:<[^>]*>)?\s+for\s+)?([\w:]+)", line)
            if m:
                return m.group(2).split("::")[-1]
            if re.match(r"^(pub\s+)?(fn|struct|enum|mod|trait)\b", line):
                return ""
        return ""

    def candidates(self, name: str) -> list[tuple]:
        c = self.by_name.get(name, [])
        non_test = [x for x in c if not x[5]]
        return non_test or c


@dataclass
class Resolution:
    status: str  # unique | ambiguous | name-only | in-code-text | absent | n/a
    n: int = 0
    target: str = ""


def resolve(idx: Index, shape: str, tok: str, doc: str) -> Resolution:
    if shape == "other":
        return Resolution("n/a")
    if shape == "path":
        p = tok[2:] if tok.startswith("./") else tok
        doc_dir = os.path.dirname(doc)
        p = p.rstrip("/")
        for cand in (p, os.path.normpath(os.path.join(doc_dir, tok))):
            if cand in idx.files or cand in idx.dirs:
                return Resolution("unique", 1, cand)
        hits = [f for f in idx.by_basename.get(os.path.basename(p), []) if f == p or f.endswith("/" + p)]
        if len(hits) == 1:
            return Resolution("unique", 1, hits[0])
        if hits:
            return Resolution("ambiguous", len(hits), hits[0])
        return Resolution("absent")
    segs = re.split(r"::|\.|#", tok)
    name = segs[-1]
    cands = idx.candidates(name)
    if shape == "qualified":
        qual = segs[-2]
        confirmed = [
            c for c in cands
            if c[2].endswith(f"{qual}::{name}") or c[2].endswith(f"{qual}.{name}") or c[6] == qual
            or Path(c[3]).stem == qual or f"/{qual}/" in f"/{c[3]}"
        ]
        if len(confirmed) == 1:
            return Resolution("unique", 1, fmt(confirmed[0]))
        if confirmed:
            return Resolution("ambiguous", len(confirmed), fmt(confirmed[0]))
        # What resolution would give if the index recorded Rust impl owners.
        owned = [c for c in cands if idx.impl_owner(c) == qual]
        if len(owned) == 1:
            return Resolution("unique-if-owner", 1, fmt(owned[0]) + f" (impl {qual})")
        if owned:
            return Resolution("ambiguous-if-owner", len(owned), fmt(owned[0]) + f" (impl {qual})")
        if cands:
            return Resolution("name-only", len(cands), fmt(cands[0]))
    else:
        if len(cands) == 1:
            return Resolution("unique", 1, fmt(cands[0]))
        if cands:
            return Resolution("ambiguous", len(cands), fmt(cands[0]))
    probe = name if shape != "qualified" else segs[0]
    return Resolution("in-code-text" if probe in idx.code_words else "absent")


def fmt(c: tuple) -> str:
    kind, name, qn, fp, sl, _t, par = c
    owner = f"{par}::" if par and not qn.startswith(par) else ""
    return f"{kind} {owner}{qn} {fp}:{sl}"


def ever_existed(repo: Path, name: str) -> bool | None:
    shallow = subprocess.run(["git", "-C", str(repo), "rev-parse", "--is-shallow-repository"],
                             capture_output=True, text=True).stdout.strip()
    if shallow == "true":
        return None
    out = subprocess.run(["git", "-C", str(repo), "log", "--all", "-S", name, "--format=%h", "-1", "--",
                          *(f"*.{e}" for e in sorted(CODE_EXTS))], capture_output=True, text=True).stdout
    return bool(out.strip())


# --------------------------------------------------------------------------- report

SYMBOL_SHAPES = ("qualified", "call", "ident:snake", "ident:camel", "ident:Capword", "ident:UPPER", "ident:word")


RULE_SHAPES = {"qualified", "call", "ident:camel"}


def in_rule(r: dict) -> bool:
    """Link only shapes that measured precise: qualified names, calls,
    camelCase identifiers, and paths with a directory component, and only when
    they resolve to exactly one target. Includes `unique-if-owner`, which
    needs the index to record Rust impl / Go receiver owners."""
    if r["status"] not in ("unique", "unique-if-owner"):
        return False
    if r["shape"] == "path":
        return "/" in r["token"]
    if r["shape"] == "call" and re.search(r"\(.*[$\"'].*\)", r["span"]):
        return False  # `old("keep")`, `log($X)`: an example of a call, not a reference
    return r["shape"] in RULE_SHAPES


def run_repo(repo: Path, out: Path, sample_n: int, history: bool, labelled_keys: set[str] | None) -> tuple:
    idx = Index(repo)
    rows = []
    for md in iter_markdown(repo):
        for sp in extract_spans(md, repo):
            shape, tok = classify(sp.text, sp.source)
            r = resolve(idx, shape, tok, sp.doc)
            rows.append({
                "repo": repo.name, "doc": sp.doc, "line": sp.line, "category": doc_category(sp.doc),
                "heading": sp.heading, "source": sp.source, "span": sp.text, "shape": shape, "token": tok,
                "status": r.status, "n": r.n, "target": r.target, "context": sp.context,
            })
    if history:
        cache: dict[str, bool | None] = {}
        for row in rows:
            if row["status"] == "absent" and row["shape"] in SYMBOL_SHAPES and row["shape"] != "ident:word":
                name = re.split(r"::|\.|#", row["token"])[-1]
                if name not in cache:
                    cache[name] = ever_existed(repo, name)
                row["ever_in_history"] = cache[name]

    table = collections.Counter((r["shape"], r["status"]) for r in rows)
    by_cat = collections.Counter((r["category"], r["status"]) for r in rows if r["status"] != "n/a")
    amb_sizes = [r["n"] for r in rows if r["status"] == "ambiguous" and r["shape"] != "path"]
    summary = {
        "repo": repo.name,
        "docs": len({r["doc"] for r in rows}),
        "spans": len(rows),
        "shape_status": {f"{s}|{st}": n for (s, st), n in sorted(table.items())},
        "category_status": {f"{c}|{st}": n for (c, st), n in sorted(by_cat.items())},
        "ambiguous_median_candidates": sorted(amb_sizes)[len(amb_sizes) // 2] if amb_sizes else 0,
        "dangling_with_history": sum(1 for r in rows if r.get("ever_in_history")),
        "dangling_never_in_history": sum(1 for r in rows if r.get("ever_in_history") is False),
    }
    with open(out / f"{repo.name}.spans.csv", "w", newline="") as fh:
        w = csv.DictWriter(fh, fieldnames=list(rows[0].keys()) + (["ever_in_history"] if history else []),
                           extrasaction="ignore")
        w.writeheader()
        w.writerows(rows)

    # Stratified sample for hand-labelling.
    strata = {
        # The precision-first linking rule: what an extractor would actually link.
        "rule": [r for r in rows if in_rule(r)],
        "rule-call": [r for r in rows if in_rule(r) and r["shape"] == "call"],
        "rule-camel": [r for r in rows if in_rule(r) and r["shape"] == "ident:camel"],
        "unique-symbol": [r for r in rows if r["status"] == "unique" and r["shape"] != "path"],
        "unique-if-owner": [r for r in rows if r["status"] == "unique-if-owner"],
        "unique-path": [r for r in rows if r["status"] == "unique" and r["shape"] == "path"],
        "name-only": [r for r in rows if r["status"] == "name-only"],
        "absent-symbol": [r for r in rows if r["status"] == "absent" and r["shape"] in SYMBOL_SHAPES],
        "absent-path": [r for r in rows if r["status"] == "absent" and r["shape"] == "path"],
    }
    # Rows already labelled (themselves a random draw) come first so labels
    # survive changes to the resolver; the rest follow in a stable hash order.
    labelled = labelled_keys or set()
    sample = []
    for name, pool in strata.items():
        # The rule strata are drawn fresh, never from earlier labels, so their
        # precision is not inherited from the strata the rule was chosen from.
        prefer = labelled if not name.startswith("rule") else set()  # labels drawn for these strata
        ordered = sorted(pool, key=lambda r: (label_key(r) not in prefer,
                                              hashlib.sha1(label_key(r).encode()).hexdigest()))
        for r in ordered[:sample_n]:
            sample.append({"stratum": name, **{k: r[k] for k in ("repo", "doc", "line", "category", "span",
                                                                   "shape", "status", "n", "target", "context")},
                           "label": ""})
    summary["strata_sizes"] = {k: len(v) for k, v in strata.items()}
    return summary, sample


STATUSES = ("unique", "unique-if-owner", "ambiguous", "ambiguous-if-owner", "name-only", "in-code-text", "absent")


def print_table(s: dict) -> None:
    """Spans grouped as symbol-shaped / plain word / path / other, by resolution."""
    t, size = collections.Counter(), collections.Counter()
    for k, n in s["shape_status"].items():
        shape, st = k.split("|")
        g = "path" if shape == "path" else "other" if shape == "other" else "word" if shape == "ident:word" else "symbol"
        t[(g, st)] += n
        size[g] += n
    print(f"\n{s['repo']}: {s['docs']} docs, {s['spans']} spans, ambiguous median {s['ambiguous_median_candidates']} "
          f"candidates, absent names seen in history {s['dangling_with_history']} / never {s['dangling_never_in_history']}")
    for g in ("symbol", "word", "path", "other"):
        cells = "  ".join(f"{st}={t[(g, st)]}" for st in STATUSES if t[(g, st)])
        print(f"  {g:6} {size[g]:6}  {cells}")


def label_key(r: dict) -> str:
    return "|".join([r["repo"], r["doc"], str(r["line"]), r["span"]])


def score_labels(sample: list[dict], labels_path: Path) -> None:
    """Report precision from hand labels (a JSON map of label_key -> label).

    Labels: right / wrong for resolved strata; stale / not-stale for absent
    symbols; broken / resolver-miss / not-a-repo-path for absent paths.
    """
    labels = {k: (v["label"] if isinstance(v, dict) else v) for k, v in json.loads(labels_path.read_text()).items()}
    by = collections.defaultdict(collections.Counter)
    unlabelled = []
    for r in sample:
        lab = labels.get(label_key(r))
        if lab is None:
            unlabelled.append(r)
            continue
        by[r["stratum"]][lab] += 1
        if r["stratum"] in ("unique-symbol", "unique-if-owner"):
            shape = "qualified" if r["shape"] == "qualified" else r["shape"]
            by[f"  shape {shape}"][lab] += 1
    print("\nhand-labelled sample:")
    for k in sorted(by, key=lambda k: (k.startswith("  "), k)):
        c = by[k]
        n = sum(c.values())
        print(f"  {k:28} n={n:3}  " + "  ".join(f"{lab}={v} ({v / n:.0%})" for lab, v in c.most_common()))
    if unlabelled:
        print(f"  {len(unlabelled)} sample rows have no label yet")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--labels", type=Path, help="JSON hand labels to score the sample against")
    ap.add_argument("repos", nargs="+", type=Path)
    ap.add_argument("--out", type=Path, default=Path("doc-refs-out"))
    ap.add_argument("--sample", type=int, default=15, help="rows per stratum per repo")
    ap.add_argument("--history", action="store_true", help="check absent names against git history (slow)")
    a = ap.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    # Reuse a label only in the strata it was drawn for, or a stratum's estimate
    # would inherit rows sampled for another.
    labelled_keys = None
    if a.labels and a.labels.exists():
        labelled_keys = {k for k, v in json.loads(a.labels.read_text()).items()
                         if not str(v.get("drawn_for", "") if isinstance(v, dict) else "").startswith("rule")}
    summaries, samples = [], []
    for repo in a.repos:
        s, smp = run_repo(repo.resolve(), a.out, a.sample, a.history, labelled_keys)
        summaries.append(s)
        samples.extend(smp)
        print_table(s)
    (a.out / "summary.json").write_text(json.dumps(summaries, indent=1))
    with open(a.out / "sample.csv", "w", newline="") as fh:
        w = csv.DictWriter(fh, fieldnames=list(samples[0].keys()))
        w.writeheader()
        w.writerows(samples)
    print(f"wrote {a.out}/summary.json, {a.out}/sample.csv and per-repo spans CSVs", file=sys.stderr)
    if a.labels:
        score_labels(samples, a.labels)


if __name__ == "__main__":
    main()
