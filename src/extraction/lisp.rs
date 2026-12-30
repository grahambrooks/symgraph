//! Emacs Lisp and Common Lisp extraction on a small S-expression reader.
//!
//! Lisp's syntax is small enough to read directly, and one reader serves both
//! dialects. tree-sitter-commonlisp was tried first: over 3,449 files (SBCL
//! and a set of libraries) it reported errors in 408, and lost about a fifth
//! of the top-level forms in those.
//!
//! The reader only knows structure. What a list means depends on its
//! operator, so the walk below knows the standard forms that bind names or
//! hold data (`let`, `lambda`, `cond`, `case`, …), and reads every other list
//! as a call. Macros are not expanded: `(with-thing (a b) …)` reports a call
//! to `a`, which stays unresolved unless the project defines a function `a`.
//!
//! Definitions are the standard forms anywhere in code, plus any other
//! top-level `(def… name …)` or `(…-define-… name …)`, since Lisp projects
//! define much through macros of their own.

use std::collections::HashSet;
use std::path::Path;

use super::{
    FILE_NODE_ID, FileStart, LineIndex, push_unresolved, qualified_name, signature_of,
    test_name_heuristic,
};
use crate::types::{
    Edge, EdgeKind, ExtractionError, ExtractionResult, Language, Node, NodeKind, Visibility,
};

// ---------------------------------------------------------------------------
// Reader
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    List,
    /// `[…]`, `#(…)`, `#s(…)`: literal data.
    Vector,
    Symbol,
    Keyword,
    Str,
    /// Numbers, characters, the dot of a pair, and other literals.
    Atom,
    /// `'x`
    Quote,
    /// `` `x ``
    Backquote,
    /// `,x` and `,@x`
    Unquote,
    /// `#'x`
    Function,
}

#[derive(Debug)]
struct Form {
    kind: Kind,
    start: usize,
    end: usize,
    /// Ids of a list's items, or of the one form a prefix applies to.
    children: Vec<usize>,
}

enum Frame {
    /// An open list (`close` is its closing bracket) or a prefix waiting for
    /// its form (`close` is `None`).
    Form { id: usize, close: Option<u8> },
    /// `#+` or `#-`, waiting for its feature expression.
    Feature { negated: bool },
    /// The form after a feature test that never holds: commented out.
    Skip,
}

struct Reader<'a> {
    text: &'a str,
    bytes: &'a [u8],
    common_lisp: bool,
    /// Treat a `(` at the start of a line as a new top-level form.
    recover: bool,
    pos: usize,
    forms: Vec<Form>,
    top: Vec<usize>,
    stack: Vec<Frame>,
    /// Offset of the first unbalanced bracket or unterminated string.
    error: Option<usize>,
}

/// `text` read into forms.
///
/// Unbalanced text is read a second time, ending any open form at the next
/// `(` that starts a line, so one bad form does not swallow the rest of the
/// file. Balanced files are not read that way: a nested form may start a line.
fn read(text: &str, common_lisp: bool) -> Reader<'_> {
    let strict = Reader::new(text, common_lisp, false).run();
    if strict.error.is_none() {
        return strict;
    }
    let mut recovered = Reader::new(text, common_lisp, true).run();
    recovered.error = recovered.error.or(strict.error);
    recovered
}

impl<'a> Reader<'a> {
    fn new(text: &'a str, common_lisp: bool, recover: bool) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            common_lisp,
            recover,
            pos: 0,
            forms: Vec::new(),
            top: Vec::new(),
            stack: Vec::new(),
            error: None,
        }
    }

    fn run(mut self) -> Self {
        if self.text.starts_with("#!") {
            self.skip_line();
        }
        while let Some(&c) = self.bytes.get(self.pos) {
            match c {
                _ if c <= b' ' => self.pos += 1,
                b';' => self.skip_line(),
                b'(' => {
                    let starts_line = self.pos == 0 || self.bytes[self.pos - 1] == b'\n';
                    if self.recover && starts_line {
                        self.close_all();
                    }
                    self.open(Kind::List, Some(b')'), 1);
                }
                b')' => self.close(c),
                b'[' if !self.common_lisp => self.open(Kind::Vector, Some(b']'), 1),
                b']' if !self.common_lisp => self.close(c),
                b'"' => self.string(),
                b'\'' => self.open(Kind::Quote, None, 1),
                b'`' => self.open(Kind::Backquote, None, 1),
                b',' => {
                    let splice = self.bytes.get(self.pos + 1) == Some(&b'@');
                    self.open(Kind::Unquote, None, 1 + usize::from(splice));
                }
                b'?' if !self.common_lisp => self.elisp_character(),
                b'#' => self.dispatch(),
                _ => {
                    let end = self.token_end(self.pos).max(self.pos + 1);
                    let kind = token_kind(&self.text[self.pos..end]);
                    self.leaf(kind, self.pos, end);
                }
            }
        }
        self.close_all();
        self
    }

    fn fail(&mut self, at: usize) {
        self.error.get_or_insert(at);
    }

    fn skip_line(&mut self) {
        let rest = &self.bytes[self.pos..];
        self.pos += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    }

    /// Start a list or a prefix whose opening syntax is `len` bytes long.
    fn open(&mut self, kind: Kind, close: Option<u8>, len: usize) {
        let id = self.forms.len();
        self.forms.push(Form {
            kind,
            start: self.pos,
            end: self.pos + len,
            children: Vec::new(),
        });
        self.stack.push(Frame::Form { id, close });
        self.pos += len;
    }

    fn close(&mut self, closer: u8) {
        self.pos += 1;
        // A prefix with nothing after it ends with the list around it.
        while matches!(
            self.stack.last(),
            Some(Frame::Form { close: None, .. } | Frame::Feature { .. } | Frame::Skip)
        ) {
            self.stack.pop();
        }
        let Some(Frame::Form {
            id,
            close: Some(expected),
        }) = self.stack.pop()
        else {
            self.fail(self.pos - 1);
            return;
        };
        if expected != closer {
            self.fail(self.pos - 1);
        }
        self.forms[id].end = self.pos;
        self.finish(id);
    }

    /// End every open form here: at the end of the text, or in recovery.
    fn close_all(&mut self) {
        let end = self.text[..self.pos].trim_end().len();
        while let Some(frame) = self.stack.pop() {
            let Frame::Form { id, close } = frame else {
                continue;
            };
            if close.is_some() {
                // The outermost open form is popped last: the likely culprit.
                self.error = Some(
                    self.error
                        .map_or(self.forms[id].start, |e| e.min(self.forms[id].start)),
                );
                self.forms[id].end = end.max(self.forms[id].end);
                self.finish(id);
            }
        }
    }

    fn leaf(&mut self, kind: Kind, start: usize, end: usize) {
        let id = self.forms.len();
        self.forms.push(Form {
            kind,
            start,
            end,
            children: Vec::new(),
        });
        self.pos = end;
        self.finish(id);
    }

    /// Hand a complete form to whatever is waiting for it.
    fn finish(&mut self, mut id: usize) {
        loop {
            match self.stack.last() {
                None => {
                    self.top.push(id);
                    return;
                }
                Some(Frame::Skip) => {
                    self.stack.pop();
                    return;
                }
                Some(&Frame::Feature { negated }) => {
                    self.stack.pop();
                    if self.never_holds(id, negated) {
                        self.stack.push(Frame::Skip);
                    }
                    return;
                }
                Some(&Frame::Form { id: parent, close }) => {
                    self.forms[parent].children.push(id);
                    if close.is_some() {
                        return;
                    }
                    self.forms[parent].end = self.forms[id].end;
                    self.stack.pop();
                    id = parent;
                }
            }
        }
    }

    /// Whether a feature test is an idiom for commenting out the next form:
    /// `#+nil`, `#+(or)`, `#-(and)`. Other tests depend on the implementation,
    /// so both of their branches are read.
    fn never_holds(&self, feature: usize, negated: bool) -> bool {
        let form = &self.forms[feature];
        let text = self.text[form.start..form.end].to_ascii_lowercase();
        if negated {
            text == "(and)"
        } else {
            matches!(text.as_str(), "nil" | ":nil" | "(or)")
        }
    }

    fn string(&mut self) {
        let start = self.pos;
        let mut i = start + 1;
        while let Some(&c) = self.bytes.get(i) {
            match c {
                b'\\' => i += 2,
                b'"' => {
                    self.leaf(Kind::Str, start, i + 1);
                    return;
                }
                // A stray quote turns the code after it into a string.
                b'\n' if self.recover && self.bytes[i + 1..].starts_with(b"(def") => break,
                _ => i += 1,
            }
        }
        self.fail(start);
        self.leaf(Kind::Str, start, i.min(self.bytes.len()));
    }

    /// The end of the character that starts at byte `at`.
    fn after_char(&self, at: usize) -> usize {
        let len = self.text.get(at..).and_then(|t| t.chars().next());
        (at + len.map_or(1, char::len_utf8)).min(self.bytes.len())
    }

    /// `?a`, `?\(`, `?\C-x`, `?\M-\C-(`
    fn elisp_character(&mut self) {
        let start = self.pos;
        let mut i = start + 1;
        if self.bytes.get(i) == Some(&b'\\') {
            i = self.token_end(self.after_char(i + 1));
            if self.bytes[i - 1] == b'-' && self.bytes.get(i).is_some_and(|&b| b > b' ') {
                i = self.after_char(i);
            }
        } else {
            i = self.after_char(i);
        }
        self.leaf(Kind::Atom, start, i);
    }

    /// Syntax starting with `#`.
    fn dispatch(&mut self) {
        let start = self.pos;
        let digits = self.bytes[start + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let i = start + 1 + digits;
        match self.bytes.get(i) {
            Some(b'\'') => self.open(Kind::Function, None, i + 1 - start),
            Some(b'(') => self.open(Kind::Vector, Some(b')'), i + 1 - start),
            Some(b'[') if !self.common_lisp => self.open(Kind::Vector, Some(b']'), i + 1 - start),
            Some(b'|') if self.common_lisp => self.block_comment(),
            Some(b'\\') if self.common_lisp => {
                let end = self.token_end(self.after_char(i + 1));
                self.leaf(Kind::Atom, start, end);
            }
            Some(&sign @ (b'+' | b'-')) if self.common_lisp => {
                self.pos = i + 1;
                self.stack.push(Frame::Feature {
                    negated: sign == b'-',
                });
            }
            // `#.form` and `#1=form`: the form is read as if it stood alone.
            Some(b'.' | b'=') => self.pos = i + 1,
            Some(b':') => {
                let end = self.token_end(i + 1);
                self.leaf(Kind::Symbol, i + 1, end);
            }
            _ => {
                let letters = self.bytes[i..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric())
                    .count();
                match self.bytes.get(i + letters) {
                    // `#s(…)`, `#2A(…)`
                    Some(b'(') => self.open(Kind::Vector, Some(b')'), i + letters + 1 - start),
                    // `#p"…"`
                    Some(b'"') => self.pos = i + letters,
                    _ => {
                        let end = self.token_end(i);
                        self.leaf(Kind::Atom, start, end);
                    }
                }
            }
        }
    }

    /// `#| … |#`, which nests.
    fn block_comment(&mut self) {
        let start = self.pos;
        let mut depth = 0;
        while self.pos < self.bytes.len() {
            let rest = &self.bytes[self.pos..];
            if rest.starts_with(b"#|") {
                depth += 1;
                self.pos += 2;
            } else if rest.starts_with(b"|#") {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return;
                }
            } else {
                self.pos += 1;
            }
        }
        self.fail(start);
    }

    /// Where the symbol or number read from `i` on ends.
    fn token_end(&self, mut i: usize) -> usize {
        while let Some(&c) = self.bytes.get(i) {
            match c {
                b'\\' => i += 2,
                b'|' if self.common_lisp => {
                    let rest = &self.bytes[i + 1..];
                    i += 1 + rest.iter().position(|&b| b == b'|').map_or(0, |n| n + 1);
                }
                b'(' | b')' | b'"' | b';' | b'\'' | b'`' | b',' => break,
                b'[' | b']' if !self.common_lisp => break,
                _ if c <= b' ' => break,
                _ => i += 1,
            }
        }
        i.min(self.bytes.len())
    }
}

fn token_kind(token: &str) -> Kind {
    let digits = token.trim_start_matches(['+', '-', '.']);
    let is_number = digits.starts_with(|c: char| c.is_ascii_digit())
        && token.ends_with(|c: char| c.is_ascii_digit() || c == '.')
        && token
            .chars()
            .all(|c| c.is_ascii_digit() || "+-./eEdDfF".contains(c));
    if token == "." || is_number {
        Kind::Atom
    } else if token.starts_with(':') {
        Kind::Keyword
    } else {
        Kind::Symbol
    }
}

// ---------------------------------------------------------------------------
// Definitions
// ---------------------------------------------------------------------------

/// How the forms after a definition's name are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// A lambda list, then code.
    Function,
    /// As `Function`; its backquoted templates are code too.
    Macro,
    /// Qualifiers, a lambda list with specializers, then code.
    Method,
    /// Code only.
    Code,
    /// The parent mode, then code.
    DerivedMode,
    /// Superclasses, then slots.
    Class,
    /// Slots.
    Struct,
    Package,
    System,
    /// A project's own defining macro: perhaps a lambda list, then code.
    Unknown,
}

/// The standard defining forms. `op` has no package or `cl-` prefix.
fn standard_definition(op: &str) -> Option<(NodeKind, Shape)> {
    Some(match op {
        "defun" | "defun*" | "defsubst" | "define-inline" | "iter-defun" | "defgeneric" => {
            (NodeKind::Function, Shape::Function)
        }
        "defmacro" | "defmacro*" => (NodeKind::Function, Shape::Macro),
        "defmethod" => (NodeKind::Method, Shape::Method),
        "defalias"
        | "define-obsolete-function-alias"
        | "define-minor-mode"
        | "define-globalized-minor-mode"
        | "define-modify-macro" => (NodeKind::Function, Shape::Code),
        "define-derived-mode" => (NodeKind::Function, Shape::DerivedMode),
        "defvar"
        | "defvar-local"
        | "defvar-keymap"
        | "defcustom"
        | "defface"
        | "defparameter"
        | "defglobal"
        | "defvaralias"
        | "define-obsolete-variable-alias"
        | "define-symbol-macro" => (NodeKind::Variable, Shape::Code),
        "defconst" | "defconstant" => (NodeKind::Constant, Shape::Code),
        "defclass" | "define-condition" => (NodeKind::Class, Shape::Class),
        "define-error" => (NodeKind::Class, Shape::Code),
        "defstruct" => (NodeKind::Struct, Shape::Struct),
        "deftype" => (NodeKind::TypeAlias, Shape::Function),
        "defpackage" | "define-package" => (NodeKind::Module, Shape::Package),
        "defsystem" => (NodeKind::Module, Shape::System),
        _ => return None,
    })
}

/// Forms named like definitions that define no symbol of their own, or only
/// add to one defined elsewhere.
fn defines_nothing(op: &str) -> bool {
    matches!(
        op,
        "define-key"
            | "define-key-after"
            | "evil-define-key"
            | "evil-define-key*"
            | "evil-define-minor-mode-key"
            | "evil-ex-define-cmd"
            | "org-defkey"
            | "define-abbrev"
            | "define-advice"
            | "define-compiler-macro"
            | "define-setf-expander"
            | "define-setf-method"
            | "defsetf"
            | "defgroup"
            | "def-edebug-spec"
            | "def-edebug-elem-spec"
    )
}

/// What a project's own `(def… name …)` macro defines, going by its name;
/// `None` when it isn't named like a defining macro. The bool marks tests.
fn guessed_definition(op: &str) -> Option<(NodeKind, bool)> {
    let is_def = |word: &str| {
        word.starts_with("def")
            && !["default", "defer", "defined", "definition"]
                .iter()
                .any(|w| word.starts_with(w))
    };
    let mut words = op.split(['-', '/', ':']).peekable();
    while words.next_if(|w| !is_def(w)).is_some() {}
    let word = words.next()?;
    // What is defined: `test` in `deftest`, `define-test` and `def-test`.
    let what = match word.strip_prefix("define").or(word.strip_prefix("def")) {
        Some("") | None => words.next().unwrap_or(""),
        Some(rest) => rest,
    };
    let kind = match what {
        "var" | "custom" | "face" | "global" | "parameter" | "option" => NodeKind::Variable,
        "const" | "constant" => NodeKind::Constant,
        "class" | "condition" => NodeKind::Class,
        "struct" | "record" => NodeKind::Struct,
        "type" => NodeKind::TypeAlias,
        _ => NodeKind::Function,
    };
    Some((kind, what.starts_with("test")))
}

/// Operators that are part of the language: calls to them say nothing.
fn is_core_operator(op: &str) -> bool {
    matches!(
        op,
        "let"
            | "let*"
            | "if"
            | "when"
            | "unless"
            | "cond"
            | "progn"
            | "prog1"
            | "prog2"
            | "setq"
            | "setf"
            | "and"
            | "or"
            | "not"
            | "lambda"
            | "while"
            | "dolist"
            | "dotimes"
            | "case"
            | "loop"
            | "block"
            | "return"
            | "return-from"
            | "the"
            | "values"
            | "eval-when"
            | "unwind-protect"
            | "condition-case"
            | "save-excursion"
            | "interactive"
            | "funcall"
            | "apply"
            | "defvar"
    )
}

// ---------------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------------

enum Work {
    /// Read a form as code.
    Code(usize),
    PopSymbol {
        is_macro: bool,
    },
    /// Forget the innermost `n` local functions.
    PopLocals(usize),
    PopTemplate,
}

struct LispExtraction<'a> {
    result: ExtractionResult,
    file_path: String,
    content: &'a str,
    lines: LineIndex,
    language: Language,
    forms: Vec<Form>,
    work: Vec<Work>,
    /// Ids of the symbols enclosing the current form, the file outermost.
    /// Code outside any definition is attributed to the file: hooks, key
    /// bindings and setup calls are often a function's only use.
    node_stack: Vec<i64>,
    /// The package `in-package` selected (see [`qualified_name`]).
    package: Option<String>,
    /// Names bound by the enclosing `flet`, `labels` and `macrolet` forms.
    locals: Vec<String>,
    macro_depth: usize,
    /// How many of a macro's backquotes enclose the current form.
    template_depth: usize,
    next_id: i64,
    file_is_test: bool,
    file_is_generated: bool,
    seen_refs: HashSet<(i64, EdgeKind, String)>,
}

/// Extract `content`, the Emacs Lisp or Common Lisp source at `path`.
pub(super) fn extract(path: &Path, content: &str, language: Language) -> ExtractionResult {
    let read = read(content, language == Language::CommonLisp);
    let (forms, top, error) = (read.forms, read.top, read.error);
    let file = FileStart::new(path, content, language);
    let mut ctx = LispExtraction {
        result: file.result,
        file_path: file.file_path,
        content,
        lines: LineIndex::new(content),
        language,
        forms,
        work: top.into_iter().rev().map(Work::Code).collect(),
        node_stack: vec![FILE_NODE_ID],
        package: None,
        locals: Vec::new(),
        macro_depth: 0,
        template_depth: 0,
        next_id: FILE_NODE_ID + 1,
        file_is_test: file.is_test,
        file_is_generated: file.is_generated,
        seen_refs: HashSet::new(),
    };
    ctx.run();

    if let Some(offset) = error {
        let (row, column) = ctx.lines.position(offset);
        ctx.result.parse_failed = true;
        ctx.result.errors.push(ExtractionError {
            message: "file contains syntax errors; symbols may be incomplete".to_string(),
            file_path: ctx.file_path.clone(),
            line: Some(row + 1),
            column: Some(column),
        });
    }
    ctx.result
}

impl LispExtraction<'_> {
    fn run(&mut self) {
        while let Some(item) = self.work.pop() {
            match item {
                Work::Code(id) => self.code(id),
                Work::PopSymbol { is_macro } => {
                    self.node_stack.pop();
                    self.macro_depth -= usize::from(is_macro);
                }
                Work::PopLocals(n) => self.locals.truncate(self.locals.len() - n),
                Work::PopTemplate => self.template_depth -= 1,
            }
        }
    }

    fn is_common_lisp(&self) -> bool {
        self.language == Language::CommonLisp
    }

    fn kind(&self, id: usize) -> Kind {
        self.forms[id].kind
    }

    fn text(&self, id: usize) -> &str {
        &self.content[self.forms[id].start..self.forms[id].end]
    }

    /// The items of a list; empty for any other form.
    fn items(&self, id: usize) -> Vec<usize> {
        match self.kind(id) {
            Kind::List => self.forms[id].children.clone(),
            _ => Vec::new(),
        }
    }

    /// A symbol's name as references are matched on it. Common Lisp's reader
    /// ignores case, and a package prefix is no part of the name.
    fn symbol(&self, id: usize) -> Option<String> {
        if self.kind(id) != Kind::Symbol {
            return None;
        }
        let text = self.text(id);
        if !self.is_common_lisp() {
            return Some(text.replace('\\', ""));
        }
        if let Some((_, escaped)) = text.split_once('|') {
            return Some(escaped.trim_end_matches('|').to_string());
        }
        let name = text.rsplit(':').next().unwrap_or(text);
        Some(name.replace('\\', "").to_lowercase())
    }

    /// The name a package, system or feature designator spells: `app`,
    /// `:app`, `#:app`, `'app` or `"APP"`.
    fn designator(&self, id: usize) -> Option<String> {
        let name = match self.kind(id) {
            Kind::Symbol => return self.symbol(id),
            Kind::Keyword => self.text(id).trim_start_matches(':'),
            Kind::Str => self.string_content(id),
            Kind::Quote => return self.designator(*self.forms[id].children.first()?),
            _ => return None,
        };
        Some(if self.is_common_lisp() {
            name.to_lowercase()
        } else {
            name.to_string()
        })
    }

    fn string_content(&self, id: usize) -> &str {
        let text = self.text(id);
        let text = text.strip_prefix('"').unwrap_or(text);
        text.strip_suffix('"').unwrap_or(text)
    }

    /// The function a name form names: `foo`, or `(setf foo)`.
    fn function_name(&self, id: usize) -> Option<String> {
        if let [setf, name] = self.items(id)[..]
            && self.symbol(setf)? == "setf"
        {
            return Some(format!("(setf {})", self.symbol(name)?));
        }
        self.symbol(id)
    }

    /// Read `ids` as code, after the current form.
    fn later(&mut self, ids: &[usize]) {
        self.work.extend(ids.iter().rev().map(|&id| Work::Code(id)));
    }

    // --- references ---

    fn push_ref(&mut self, name: String, kind: EdgeKind, at: usize, detail: Option<&str>) {
        if matches!(name.as_str(), "nil" | "t") {
            return;
        }
        let source_id = *self.node_stack.last().unwrap_or(&FILE_NODE_ID);
        let (row, column) = self.lines.position(self.forms[at].start);
        push_unresolved(
            &mut self.result,
            &mut self.seen_refs,
            &self.file_path,
            (source_id, name, kind, detail.map(str::to_string)),
            (row + 1, column),
        );
    }

    /// Record a use of `id`'s symbol, whatever it names.
    fn mention(&mut self, id: usize, kind: EdgeKind, detail: Option<&str>) {
        if let Some(name) = self.function_name(id)
            && !self.locals.contains(&name)
        {
            self.push_ref(name, kind, id, detail);
        }
    }

    /// Record a variable's read or write, if its name marks it as global:
    /// `prefix-name` in Emacs Lisp, `*name*` or `+name+` in Common Lisp.
    /// Every local variable would be an unresolvable reference otherwise.
    fn variable(&mut self, id: usize, kind: EdgeKind) {
        let Some(name) = self.symbol(id) else {
            return;
        };
        let is_global = if self.is_common_lisp() {
            name.len() > 2
                && ['*', '+']
                    .iter()
                    .any(|&c| name.starts_with(c) && name.ends_with(c))
        } else {
            name.trim_start_matches(['-', '_', '&'])
                .contains(['-', '/'])
        };
        if is_global {
            self.push_ref(name, kind, id, None);
        }
    }

    // --- walking code ---

    fn code(&mut self, id: usize) {
        let child = self.forms[id].children.first().copied();
        match (self.kind(id), child) {
            (Kind::List, _) => self.list(id),
            (Kind::Symbol, _) => self.variable(id, EdgeKind::Accesses),
            (Kind::Unquote, Some(child)) => self.work.push(Work::Code(child)),
            (Kind::Function, Some(child)) => self.function_object(child),
            (Kind::Quote, Some(child)) => match self.kind(child) {
                Kind::Symbol => self.mention(child, EdgeKind::References, Some("quoted")),
                _ if self.is_lambda(child) => self.work.push(Work::Code(child)),
                _ => self.unquoted(child),
            },
            // What a macro's template calls, the macro's users call.
            (Kind::Backquote, Some(child)) if self.macro_depth > 0 => {
                self.template_depth += 1;
                self.work.push(Work::PopTemplate);
                self.work.push(Work::Code(child));
            }
            (Kind::Backquote, Some(child)) => self.unquoted(child),
            _ => {}
        }
    }

    fn is_lambda(&self, id: usize) -> bool {
        let head = self.items(id).first().and_then(|&h| self.symbol(h));
        head.as_deref() == Some("lambda")
    }

    /// `#'name` and `(function name)`.
    fn function_object(&mut self, id: usize) {
        if self.is_lambda(id) {
            self.work.push(Work::Code(id));
        } else {
            self.mention(id, EdgeKind::References, Some("function"));
        }
    }

    /// Read the unquoted parts of the data `id` as code.
    fn unquoted(&mut self, id: usize) {
        let mut data = vec![id];
        while let Some(id) = data.pop() {
            if self.kind(id) == Kind::Unquote {
                self.work.push(Work::Code(id));
            } else {
                data.extend(&self.forms[id].children);
            }
        }
    }

    fn list(&mut self, id: usize) {
        let items = self.forms[id].children.clone();
        let Some(&head) = items.first() else {
            return;
        };
        // `("C-c x" . command)` and `(hook . function)`, unquoted in macros
        // such as `use-package`: names, not a call.
        let is_pair = items.get(1).is_some_and(|&dot| self.text(dot) == ".");
        if is_pair || self.kind(head) == Kind::Str {
            for &item in items.iter().rev() {
                match self.kind(item) {
                    Kind::Symbol => self.mention(item, EdgeKind::References, None),
                    _ => self.work.push(Work::Code(item)),
                }
            }
            return;
        }
        let Some(full_op) = self.symbol(head) else {
            self.later(&items);
            return;
        };
        let op = full_op.strip_prefix("cl-").unwrap_or(&full_op).to_string();
        if self.define(id, &items, &op) {
            return;
        }
        if !is_core_operator(&op) {
            self.mention(head, EdgeKind::Calls, None);
        }
        self.arguments(&op, &items);
    }

    /// Read a call's arguments, minding the operators that bind names or
    /// take something other than code.
    fn arguments(&mut self, op: &str, items: &[usize]) {
        let first = items.get(1).copied();
        let rest = items.get(2..).unwrap_or_default();
        match op {
            "quote" | "declare" | "declaim" | "proclaim" | "declare-function" | "provide" => {}
            // `(defvar x)` only tells the Emacs compiler that `x` is special.
            "defvar" => {}
            "function" => {
                if let Some(name) = first {
                    self.function_object(name);
                }
            }
            "in-package" => {
                if self.node_stack.len() == 1 {
                    self.package = first.and_then(|p| self.designator(p));
                }
            }
            "require" | "load" | "load-file" | "load-library" if !self.is_common_lisp() => {
                self.import_file(first);
                self.later(&items[1..]);
            }
            "funcall" | "apply" => {
                if let Some(first) = first
                    && matches!(self.kind(first), Kind::Function | Kind::Quote)
                    && let Some(&name) = self.forms[first].children.first()
                    && self.kind(name) == Kind::Symbol
                {
                    self.mention(name, EdgeKind::Calls, None);
                    self.later(rest);
                } else {
                    self.later(&items[1..]);
                }
            }
            "let" | "let*" | "letrec" | "dlet" | "letf" | "letf*" | "lexical-let"
            | "lexical-let*" | "when-let" | "when-let*" | "if-let" | "if-let*" | "and-let*"
            | "while-let" | "pcase-let" | "pcase-let*" | "symbol-macrolet" | "handler-bind"
            | "prog" | "prog*" | "do" | "do*" => {
                self.later(rest);
                for binding in first.map(|f| self.items(f)).unwrap_or_default() {
                    self.binding(binding);
                }
            }
            "flet" | "flet*" | "labels" | "macrolet" => self.local_functions(first, rest),
            "lambda" => {
                self.later(rest);
                self.lambda_list(first, false);
            }
            // `(dolist (var list) …)`, `(with-open-file (var path) …)`
            "dolist"
            | "dotimes"
            | "pcase-dolist"
            | "seq-doseq"
            | "with-open-file"
            | "with-open-stream"
            | "with-output-to-string"
            | "with-input-from-string"
            | "do-symbols"
            | "do-external-symbols" => {
                self.later(rest);
                if let Some(first) = first {
                    self.binding(first);
                }
            }
            "multiple-value-bind"
            | "destructuring-bind"
            | "seq-let"
            | "with-slots"
            | "eval-when" => self.later(rest),
            "with-accessors" => {
                self.later(rest);
                for pair in first.map(|f| self.items(f)).unwrap_or_default() {
                    if let Some(&accessor) = self.items(pair).get(1) {
                        self.mention(accessor, EdgeKind::Calls, None);
                    }
                }
            }
            "cond" => {
                for &clause in items[1..].iter().rev() {
                    let clause = self.items(clause);
                    self.later(&clause);
                }
            }
            "case" | "ecase" | "ccase" | "typecase" | "etypecase" | "ctypecase" | "pcase"
            | "pcase-exhaustive" => {
                self.clauses(rest, op.ends_with("typecase"), false);
                self.later(first.as_slice());
            }
            "condition-case" | "condition-case-unless-debug" => {
                self.clauses(rest.get(1..).unwrap_or_default(), false, false);
                self.later(rest.get(..1).unwrap_or_default());
            }
            "handler-case" | "restart-case" => {
                self.clauses(rest, op == "handler-case", true);
                self.later(first.as_slice());
            }
            "setq" | "setq-local" | "setq-default" | "psetq" | "setf" | "psetf" => {
                for pair in items[1..].chunks(2).rev() {
                    self.later(&pair[1..]);
                    self.place(pair[0]);
                }
            }
            "incf" | "decf" | "pop" => {
                self.later(rest);
                if let Some(place) = first {
                    self.place(place);
                }
            }
            "push" | "pushnew" => {
                self.later(rest.get(1..).unwrap_or_default());
                self.later(first.as_slice());
                if let Some(&place) = rest.first() {
                    self.place(place);
                }
            }
            _ => self.later(&items[1..]),
        }
    }

    /// `(name value…)` or `name`: only the value is code. A `letf` place
    /// (`(symbol-function 'f)`) is code as well.
    fn binding(&mut self, id: usize) {
        let items = self.items(id);
        if let Some((&name, values)) = items.split_first() {
            self.later(values);
            if self.kind(name) == Kind::List {
                self.work.push(Work::Code(name));
            }
        }
    }

    /// Clauses that start with a key, type or condition. With `lambda_list`,
    /// a lambda list follows it.
    fn clauses(&mut self, clauses: &[usize], names_type: bool, lambda_list: bool) {
        for &clause in clauses.iter().rev() {
            let items = self.items(clause);
            let Some(&key) = items.first() else {
                continue;
            };
            if names_type {
                self.mention(key, EdgeKind::TypeOf, None);
            }
            let body = 1 + usize::from(lambda_list);
            self.later(items.get(body..).unwrap_or_default());
        }
    }

    fn local_functions(&mut self, bindings: Option<usize>, body: &[usize]) {
        let bindings: Vec<_> = bindings
            .map(|b| self.items(b))
            .unwrap_or_default()
            .into_iter()
            .map(|b| self.items(b))
            .collect();
        let names: Vec<_> = bindings
            .iter()
            .filter_map(|b| self.symbol(*b.first()?))
            .collect();
        self.work.push(Work::PopLocals(names.len()));
        self.locals.extend(names);
        self.later(body);
        for binding in bindings {
            self.later(binding.get(2..).unwrap_or_default());
            match binding.get(1) {
                Some(&list) if self.kind(list) == Kind::List && binding.len() > 2 => {
                    self.lambda_list(Some(list), false);
                }
                // `cl-flet` also takes an expression: `(name #'function)`.
                Some(&value) => self.work.push(Work::Code(value)),
                None => {}
            }
        }
    }

    /// Default values are a lambda list's only code. A method's parameters
    /// name the types it specializes on.
    fn lambda_list(&mut self, id: Option<usize>, is_method: bool) {
        for parameter in id.map(|id| self.items(id)).unwrap_or_default() {
            let items = self.items(parameter);
            match items.get(1) {
                Some(&class) if is_method && self.kind(class) == Kind::Symbol => {
                    self.mention(class, EdgeKind::TypeOf, None);
                }
                Some(&default) => self.work.push(Work::Code(default)),
                None => {}
            }
        }
    }

    /// The target of an assignment. `(setf (area x) v)` reads like a call to
    /// `area`, and calls `(setf area)` if that is defined.
    fn place(&mut self, id: usize) {
        if self.kind(id) == Kind::Symbol {
            self.variable(id, EdgeKind::Mutates);
            return;
        }
        if let Some(name) = self.items(id).first().and_then(|&h| self.symbol(h)) {
            self.push_ref(format!("(setf {name})"), EdgeKind::Calls, id, None);
        }
        self.work.push(Work::Code(id));
    }

    /// An Emacs Lisp file loaded by name. `(require 'foo)` names a feature,
    /// which by convention `foo.el` provides.
    fn import_file(&mut self, id: Option<usize>) {
        let Some((id, name)) = id.and_then(|id| Some((id, self.designator(id)?))) else {
            return;
        };
        let file = name.rsplit('/').next().unwrap_or(&name);
        let file = file.strip_suffix(".el").unwrap_or(file);
        if !file.is_empty() {
            self.push_ref(format!("{file}.el"), EdgeKind::Imports, id, None);
        }
    }

    // --- definitions ---

    /// Emit the symbol the list `id` defines and queue its body. False when
    /// it defines none.
    fn define(&mut self, id: usize, items: &[usize], op: &str) -> bool {
        let standard = standard_definition(op);
        // In a macro's template: a definition in the code using the macro.
        if self.template_depth > 0 {
            if let Some((_, shape)) = standard {
                self.body(shape, items, op);
            }
            return standard.is_some();
        }
        if op == "defvar" && items.len() == 2 && !self.is_common_lisp() {
            return false;
        }
        let (kind, shape, is_test) = match standard {
            Some((kind, shape)) => (kind, shape, false),
            None if self.node_stack.len() == 1 && !defines_nothing(op) => {
                match guessed_definition(op) {
                    Some((kind, is_test)) => (kind, Shape::Unknown, is_test),
                    None => return false,
                }
            }
            None => return false,
        };
        let Some(name) = items.get(1).and_then(|&n| self.defined_name(n, shape)) else {
            return false;
        };

        let owner = match shape {
            Shape::Method => self.specialized_class(items),
            _ => None,
        };
        let docstring = self.docstring(items, kind, shape);
        let symbol = self.emit(id, kind, &name, owner, docstring, is_test);
        self.node_stack.push(symbol);
        let is_macro = shape == Shape::Macro;
        self.macro_depth += usize::from(is_macro);
        self.work.push(Work::PopSymbol { is_macro });
        match shape {
            Shape::Struct => self.structure(&name, items),
            _ => self.body(shape, items, op),
        }
        true
    }

    /// The name a definition's second item gives it.
    fn defined_name(&self, id: usize, shape: Shape) -> Option<String> {
        let name = match (self.kind(id), shape) {
            (_, Shape::Package | Shape::System) => self.designator(id)?,
            (Kind::Quote | Kind::Function, _) => self.symbol(*self.forms[id].children.first()?)?,
            (Kind::Str, Shape::Unknown) => self.string_content(id).to_string(),
            // `(setf name)`, or a name with options: `(name (:include base))`
            (Kind::List, _) => match self.function_name(id) {
                Some(name) => name,
                None => self.symbol(*self.items(id).first()?)?,
            },
            _ => self.symbol(id)?,
        };
        (!name.is_empty() && name != "nil").then_some(name)
    }

    /// Queue what follows a definition's name.
    fn body(&mut self, shape: Shape, items: &[usize], op: &str) {
        let first = items.get(2).copied();
        let from = |n: usize| items.get(n..).unwrap_or_default();
        match shape {
            Shape::Function | Shape::Macro => {
                self.later(from(3));
                self.lambda_list(first, false);
            }
            Shape::Method => {
                let list = self.method_lambda_list(items);
                self.later(from(list.map_or(2, |i| i + 1)));
                self.lambda_list(list.map(|i| items[i]), true);
            }
            Shape::DerivedMode => {
                self.later(from(3));
                if let Some(parent) = first {
                    self.mention(parent, EdgeKind::Calls, None);
                }
            }
            Shape::Class => {
                for parent in first.map(|f| self.items(f)).unwrap_or_default() {
                    self.mention(parent, EdgeKind::Extends, None);
                }
                for slot in items.get(3).map(|&s| self.items(s)).unwrap_or_default() {
                    self.slot(slot);
                }
            }
            Shape::Package => self.package_options(from(2)),
            Shape::System => self.system_options(from(2)),
            Shape::Unknown => {
                // `(evil-define-command name (a b) …)`; but in a test, or as
                // the last form, `(a b)` is a call.
                let is_lambda_list = guessed_definition(op).is_some_and(|(_, test)| !test)
                    && items.len() > 3
                    && first.is_some_and(|f| {
                        let parameters = self.items(f);
                        !parameters.is_empty()
                            && parameters.iter().all(|&p| self.kind(p) == Kind::Symbol)
                    });
                self.later(from(2 + usize::from(is_lambda_list)));
            }
            Shape::Code | Shape::Struct => self.later(from(2)),
        }
    }

    /// Where a method's lambda list is, after any qualifiers (`:around`).
    fn method_lambda_list(&self, items: &[usize]) -> Option<usize> {
        (2..items.len()).find(|&i| self.kind(items[i]) == Kind::List)
    }

    /// The first class a method specializes on. It qualifies the method's
    /// name, which every method of the generic function shares.
    fn specialized_class(&self, items: &[usize]) -> Option<String> {
        let list = items[self.method_lambda_list(items)?];
        self.items(list)
            .into_iter()
            .filter_map(|p| self.symbol(*self.items(p).get(1)?))
            .find(|class| class != "t")
    }

    /// A class's slot and the accessors it defines.
    fn slot(&mut self, id: usize) {
        let items = self.items(id);
        let name = items.first().copied().unwrap_or(id);
        if self.template_depth > 0 {
            return;
        }
        let Some(name) = self.symbol(name) else {
            return;
        };
        self.emit(id, NodeKind::Field, &name, None, None, false);
        for option in items.get(1..).unwrap_or_default().chunks(2) {
            let &[key, value] = option else {
                continue;
            };
            match self.text(key).to_lowercase().as_str() {
                ":accessor" | ":reader" | ":writer" => {
                    if let Some(name) = self.function_name(value) {
                        self.emit(id, NodeKind::Method, &name, None, None, false);
                    }
                }
                ":type" => self.mention(value, EdgeKind::TypeOf, None),
                ":initform" => self.work.push(Work::Code(value)),
                _ => {}
            }
        }
    }

    /// A structure's constructors and slot accessors: functions no source
    /// form defines, so they are placed at the name and at each slot.
    fn structure(&mut self, name: &str, items: &[usize]) {
        let mut prefix = format!("{name}-");
        let mut constructors = Vec::new();
        let mut default_constructor = true;
        for option in self.items(items[1]).into_iter().skip(1) {
            let option = self.items(option);
            let Some(&key) = option.first() else {
                continue;
            };
            let value = option.get(1).copied();
            match self.text(key).to_lowercase().as_str() {
                ":include" => {
                    if let Some(parent) = value {
                        self.mention(parent, EdgeKind::Extends, None);
                    }
                }
                ":conc-name" => {
                    prefix = value
                        .and_then(|v| self.designator(v))
                        .filter(|p| p != "nil")
                        .unwrap_or_default();
                }
                ":constructor" => {
                    if let Some(name) = value.and_then(|v| self.symbol(v)) {
                        default_constructor = false;
                        if name != "nil" {
                            constructors.push(name);
                        }
                    }
                }
                _ => {}
            }
        }
        if default_constructor {
            constructors.push(format!("make-{name}"));
        }
        for constructor in constructors {
            self.emit(
                items[1],
                NodeKind::Function,
                &constructor,
                None,
                None,
                false,
            );
        }
        for &slot in &items[2..] {
            let slot_items = self.items(slot);
            let name = slot_items.first().copied().unwrap_or(slot);
            if let Some(name) = self.symbol(name) {
                let accessor = format!("{prefix}{name}");
                self.emit(slot, NodeKind::Method, &accessor, None, None, false);
                self.later(slot_items.get(1..2).unwrap_or_default());
            }
        }
    }

    fn package_options(&mut self, options: &[usize]) {
        for &option in options {
            let items = self.items(option);
            let Some((&key, values)) = items.split_first() else {
                continue;
            };
            match self.text(key).to_lowercase().as_str() {
                ":use" | ":import-from" | ":mix" | ":reexport" | ":use-reexport" => {
                    self.imports(values);
                }
                ":local-nicknames" => {
                    for &pair in values {
                        let pair = self.items(pair);
                        self.imports(pair.get(1..).unwrap_or_default());
                    }
                }
                _ => {}
            }
        }
    }

    fn system_options(&mut self, options: &[usize]) {
        for option in options.chunks(2) {
            let is_dependencies = self.text(option[0]).to_lowercase().ends_with("depends-on");
            match option.get(1) {
                Some(&systems) if is_dependencies => {
                    let systems = self.items(systems);
                    self.imports(&systems);
                }
                _ => self.later(option),
            }
        }
    }

    fn imports(&mut self, ids: &[usize]) {
        for &id in ids {
            if let Some(name) = self.designator(id) {
                self.push_ref(name, EdgeKind::Imports, id, None);
            }
        }
    }

    fn docstring(&self, items: &[usize], kind: NodeKind, shape: Shape) -> Option<String> {
        let string_in = |range: std::ops::Range<usize>| {
            items
                .get(range.start..range.end.min(items.len()))?
                .iter()
                .copied()
                .find(|&i| self.kind(i) == Kind::Str)
        };
        let id = match (shape, kind) {
            (Shape::Class, _) => items.iter().skip(4).find_map(|&option| {
                let option = self.items(option);
                let is_doc = self.text(*option.first()?).to_lowercase() == ":documentation";
                option.get(1).copied().filter(|_| is_doc)
            }),
            // `(define-derived-mode name parent "Name" "Doc.")`
            (Shape::DerivedMode, _) => string_in(4..5),
            (Shape::Package | Shape::System, _) => None,
            (_, NodeKind::Variable | NodeKind::Constant) => string_in(3..4),
            _ => string_in(2..5),
        }?;
        let text = self.string_content(id).replace("\\\"", "\"");
        (!text.trim().is_empty()).then(|| text.trim().to_string())
    }

    /// Add the symbol `name`, defined by the form `id`, to the innermost
    /// enclosing symbol.
    fn emit(
        &mut self,
        id: usize,
        kind: NodeKind,
        name: &str,
        owner: Option<String>,
        docstring: Option<String>,
        is_test: bool,
    ) -> i64 {
        let form = &self.forms[id];
        let (start_row, start_col) = self.lines.position(form.start);
        let (end_row, end_col) = self.lines.position(form.end);
        let owners: Vec<_> = (self.package.clone().map(|p| (1, p)).into_iter())
            .chain(owner.map(|o| (self.node_stack.len(), o)))
            .collect();
        // By convention: `prefix--name` in Emacs Lisp, `%name` in Common Lisp.
        let is_private = if self.is_common_lisp() {
            name.starts_with('%')
        } else {
            name.contains("--")
        };
        let is_test = self.file_is_test
            || is_test
            || (kind == NodeKind::Function
                && (test_name_heuristic(name)
                    || name.starts_with("test-")
                    || name.ends_with("-test")));

        let symbol_id = self.next_id;
        self.next_id += 1;
        let symbol = Node::builder(kind, name, self.file_path.clone(), self.language)
            .id(symbol_id)
            .qualified_name(qualified_name(
                &self.result.nodes,
                &self.node_stack,
                &owners,
                name,
            ))
            .span(start_row + 1, end_row + 1, start_col, end_col)
            .signature(signature_of(self.text(id), kind))
            .visibility(if is_private {
                Visibility::Private
            } else {
                Visibility::Public
            })
            .docstring(docstring)
            .is_exported(!is_private)
            .is_test(is_test)
            .is_generated(self.file_is_generated)
            .build();
        self.result.nodes.push(symbol);
        if let Some(&parent_id) = self.node_stack.last() {
            self.result
                .edges
                .push(Edge::new(parent_id, symbol_id, EdgeKind::Contains).at(
                    self.file_path.clone(),
                    start_row + 1,
                    start_col,
                ));
        }
        symbol_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extraction::Extractor;

    fn elisp(code: &str) -> ExtractionResult {
        Extractor::new().extract_file("app.el", code)
    }

    fn lisp(code: &str) -> ExtractionResult {
        Extractor::new().extract_file("app.lisp", code)
    }

    /// `kind qualified-name` of every symbol but the file.
    fn symbols(result: &ExtractionResult) -> Vec<String> {
        result.nodes[1..]
            .iter()
            .map(|n| {
                let name = n.qualified_name.as_deref().unwrap_or(&n.name);
                format!("{} {name}", n.kind.as_str())
            })
            .collect()
    }

    /// Names `source` refers to with edges of `kind`.
    fn refs(result: &ExtractionResult, source: &str, kind: EdgeKind) -> Vec<String> {
        let id = result.nodes.iter().find(|n| n.name == source).unwrap().id;
        result
            .unresolved_refs
            .iter()
            .filter(|r| r.source_node_id == id && r.kind == kind)
            .map(|r| r.reference_name.clone())
            .collect()
    }

    #[test]
    fn test_elisp_definitions() {
        let result = elisp(
            r#"(require 'cl-lib)
(defvar app-external)
(defvar app-mode-map nil "Keys.")
(defcustom app-size 10 "Size." :type 'integer)
(defconst app-version "1")
(defun app--helper (x) "Help with X." x)
(cl-defun app-run (&key (size app-size)) (app--helper size))
(define-minor-mode app-mode "Mode." :lighter " A")
(evil-define-command app-quit (bang) (interactive) (app-run))
(ert-deftest app-runs () (should (app-run)))
(define-key app-mode-map "a" #'app-run)
"#,
        );
        assert!(!result.parse_failed);
        assert_eq!(
            symbols(&result),
            [
                "variable app-mode-map",
                "variable app-size",
                "constant app-version",
                "function app--helper",
                "function app-run",
                "function app-mode",
                "function app-quit",
                "function app-runs",
            ]
        );
        let helper = result
            .nodes
            .iter()
            .find(|n| n.name == "app--helper")
            .unwrap();
        assert_eq!(helper.docstring.as_deref(), Some("Help with X."));
        assert_eq!(helper.visibility, Visibility::Private);
        assert!(
            result
                .nodes
                .iter()
                .find(|n| n.name == "app-runs")
                .unwrap()
                .is_test
        );
        assert_eq!(refs(&result, "app-run", EdgeKind::Calls), ["app--helper"]);
        assert_eq!(refs(&result, "app-quit", EdgeKind::Calls), ["app-run"]);
        assert_eq!(refs(&result, "app.el", EdgeKind::Imports), ["cl-lib.el"]);
        assert!(refs(&result, "app.el", EdgeKind::References).contains(&"app-run".to_string()));
    }

    #[test]
    fn test_bindings_and_data_are_not_calls() {
        let result = elisp(
            r#"(defun f (list)
  (let ((bar 1) (baz (g list)))
    (cond (bar (h)) (t '(quoted call)))
    (pcase list ('a (i)) (`(b ,c) (j c)))
    (dolist (item (k)) (funcall #'l item))
    (condition-case nil (m) (error (n)))
    (cl-flet ((local (x) (o x))) (local 1))
    (mapcar #'p list)))"#,
        );
        let calls = refs(&result, "f", EdgeKind::Calls);
        for call in ["g", "h", "i", "j", "k", "l", "m", "n", "o"] {
            assert!(calls.iter().any(|c| c == call), "{call} missing: {calls:?}");
        }
        for not_call in ["bar", "baz", "quoted", "item", "local", "error", "b"] {
            assert!(
                !calls.iter().any(|c| c == not_call),
                "{not_call}: {calls:?}"
            );
        }
        assert_eq!(refs(&result, "f", EdgeKind::References), ["p"]);
    }

    #[test]
    fn test_common_lisp_definitions() {
        let result = lisp(
            r#"(defpackage #:app (:use #:cl) (:export #:area))
(in-package #:app)
(defclass square (shape) ((side :initarg :side :accessor side)))
(defstruct (point (:conc-name pt-)) x (y 0))
(defgeneric area (s))
(defmethod area ((s square)) (* (side s) (side s)))
(DEFUN Main () (app::area (make-point :x 1)))
(define-route home (:get "/") (main))
(define-test main-works (main))
"#,
        );
        assert!(!result.parse_failed);
        assert_eq!(
            symbols(&result),
            [
                "module app",
                "class app::square",
                "field app::square::side",
                "method app::square::side",
                "struct app::point",
                "function app::point::make-point",
                "method app::point::pt-x",
                "method app::point::pt-y",
                "function app::area",
                "method app::square::area",
                "function app::main",
                "function app::home",
                "function app::main-works",
            ]
        );
        assert_eq!(refs(&result, "square", EdgeKind::Extends), ["shape"]);
        assert_eq!(
            refs(&result, "main", EdgeKind::Calls),
            ["area", "make-point"]
        );
        assert_eq!(refs(&result, "main-works", EdgeKind::Calls), ["main"]);
    }

    #[test]
    fn test_common_lisp_reader_syntax() {
        let result = lisp(
            r#"#| (defun hidden ()) #| nested |# |#
#+nil (defun disabled () 1)
#+sbcl (defun on-sbcl () #\( (f))
#-sbcl (defun off-sbcl () #\) (g))
(defun strings () "a \" (defun no ())" '|odd ( name| (h))
"#,
        );
        assert!(!result.parse_failed, "{:?}", result.errors);
        assert_eq!(
            symbols(&result),
            ["function on-sbcl", "function off-sbcl", "function strings"]
        );
        assert_eq!(refs(&result, "strings", EdgeKind::Calls), ["h"]);
    }

    #[test]
    fn test_elisp_reader_syntax() {
        let result =
            elisp("(defun f () (list ?\\( ?\\) ?\" ?\\C-x ?\\; ?a) [1 (no)] (g))\n(defun h ())\n");
        assert!(!result.parse_failed, "{:?}", result.errors);
        assert_eq!(symbols(&result), ["function f", "function h"]);
        assert_eq!(refs(&result, "f", EdgeKind::Calls), ["list", "g"]);
    }

    #[test]
    fn test_macro_templates_call_and_define_nothing() {
        let result = lisp("(defmacro with-x (&body body) `(progn (setup) (defun gen ()) ,@body))");
        assert_eq!(symbols(&result), ["function with-x"]);
        assert_eq!(refs(&result, "with-x", EdgeKind::Calls), ["setup"]);
    }

    #[test]
    fn test_unbalanced_form_does_not_hide_the_next() {
        for code in [
            "(defun a () (b)\n\n(defun c () (d))\n",
            "(defun a () \"x)\n\n(defun c () (d))\n",
        ] {
            let result = elisp(code);
            assert!(result.parse_failed);
            assert_eq!(symbols(&result), ["function a", "function c"], "{code}");
            assert_eq!(refs(&result, "c", EdgeKind::Calls), ["d"]);
        }
    }
}
