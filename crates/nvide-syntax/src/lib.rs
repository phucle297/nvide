//! Incremental Tree-sitter highlighting on a background thread.

use std::{
    collections::HashMap,
    ops::{ControlFlow, Range},
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};
use tree_sitter::{
    InputEdit, ParseOptions, Parser, Point, Query, QueryCursor, QueryCursorOptions,
    StreamingIterator, Tree,
};

/// Larger files are shown without colors, because every edit copies the text to the parser.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Language {
    Rust,
    Lua,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Json,
    Toml,
    Markdown,
}

impl Language {
    pub fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "lua" => Some(Self::Lua),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "json" => Some(Self::Json),
            "toml" => Some(Self::Toml),
            "md" | "markdown" => Some(Self::Markdown),
            _ => None,
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Lua => tree_sitter_lua::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Json => tree_sitter_json::LANGUAGE.into(),
            Self::Toml => tree_sitter_toml_ng::LANGUAGE.into(),
            Self::Markdown => tree_sitter_md::LANGUAGE.into(),
        }
    }

    fn query(self) -> String {
        let parts: &[&str] = match self {
            Self::Rust => &[tree_sitter_rust::HIGHLIGHTS_QUERY],
            Self::Lua => &[tree_sitter_lua::HIGHLIGHTS_QUERY],
            // The TypeScript queries only add to those of JavaScript.
            Self::TypeScript => &[
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
            ],
            Self::Tsx => &[
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
            ],
            Self::JavaScript => &[
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
            ],
            Self::Python => &[tree_sitter_python::HIGHLIGHTS_QUERY],
            Self::Go => &[tree_sitter_go::HIGHLIGHTS_QUERY],
            // The published query colors names like any other string.
            Self::Json => &[
                tree_sitter_json::HIGHLIGHTS_QUERY,
                "(pair key: (string) @property)",
            ],
            // The published query means the names of pairs but captures whole pairs.
            Self::Toml => &[
                tree_sitter_toml_ng::HIGHLIGHTS_QUERY,
                "(pair (bare_key) @property) (pair (dotted_key (bare_key) @property))",
            ],
            Self::Markdown => &[tree_sitter_md::HIGHLIGHT_QUERY_BLOCK],
        };
        parts.join("\n")
    }

    /// Whether an earlier pattern of the query goes before a later one for the same text.
    fn earlier_pattern_wins(self) -> bool {
        self == Self::Go
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Style {
    Attribute,
    Comment,
    Constant,
    Function,
    Keyword,
    Property,
    String,
    Type,
}

impl Style {
    /// Captures without a style, such as punctuation, keep the plain text color.
    fn of(capture: &str) -> Option<Self> {
        // Markdown names its captures `text.title` and so on.
        let capture = capture.strip_prefix("text.").unwrap_or(capture);
        Some(match capture.split('.').next()? {
            "attribute" | "label" | "preproc" => Self::Attribute,
            "comment" => Self::Comment,
            "boolean" | "constant" | "escape" | "number" => Self::Constant,
            "function" | "method" => Self::Function,
            "conditional" | "keyword" | "repeat" | "title" => Self::Keyword,
            "field" | "property" | "reference" | "uri" => Self::Property,
            "literal" | "string" => Self::String,
            "constructor" | "tag" | "type" => Self::Type,
            _ => return None,
        })
    }
}

/// A parsed text. Ranges are byte offsets.
#[derive(Clone, Debug)]
pub struct Syntax {
    language: Language,
    text: String,
    tree: Tree,
}

impl Syntax {
    /// Parses `text`, reusing the unchanged parts of `previous`. Returns `None` if the grammar
    /// cannot be loaded.
    pub fn parse(language: Language, text: String, previous: Option<Self>) -> Option<Self> {
        let mut parser = Parser::new();
        parser.set_language(&language.grammar()).ok()?;
        let old = previous
            .filter(|previous| previous.language == language)
            .map(|mut previous| {
                if let Some(edit) = difference(&previous.text, &text) {
                    previous.tree.edit(&edit);
                }
                previous.tree
            });
        let tree = parser.parse(&text, old.as_ref())?;
        Some(Self {
            language,
            text,
            tree,
        })
    }
}

/// The one edit that turns `old` into `new`, or `None` when they are equal.
fn difference(old: &str, new: &str) -> Option<InputEdit> {
    if old == new {
        return None;
    }
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let shared = a.len().min(b.len()) - start;
    let mut end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(shared)
        .take_while(|(x, y)| x == y)
        .count();
    while !old.is_char_boundary(a.len() - end) || !new.is_char_boundary(b.len() - end) {
        end -= 1;
    }
    let (old_end, new_end) = (a.len() - end, b.len() - end);
    Some(InputEdit {
        start_byte: start,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: point(old, start),
        old_end_position: point(old, old_end),
        new_end_position: point(new, new_end),
    })
}

fn point(text: &str, at: usize) -> Point {
    let before = &text.as_bytes()[..at];
    let line_start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    Point {
        row: before.iter().filter(|&&b| b == b'\n').count(),
        column: at - line_start,
    }
}

/// A query with the style of each capture.
type StyledQuery = (Query, Vec<Option<Style>>);

fn styled_query(grammar: &tree_sitter::Language, query: &str) -> Option<StyledQuery> {
    let query = Query::new(grammar, query).ok()?;
    let styles = query.capture_names().iter().map(|n| Style::of(n)).collect();
    Some((query, styles))
}

/// A captured range with what decides which capture wins.
type Captured = (usize, std::cmp::Reverse<usize>, bool, usize, Option<Style>);

/// Tells Tree-sitter to stop at a deadline.
fn until(deadline: Instant) -> ControlFlow<()> {
    if Instant::now() < deadline {
        ControlFlow::Continue(())
    } else {
        ControlFlow::Break(())
    }
}

fn capture(
    (query, styles): &StyledQuery,
    tree: &Tree,
    text: &str,
    range: Range<usize>,
    deadline: Instant,
    found: &mut Vec<Captured>,
) {
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(range);
    let mut progress = |_: &_| until(deadline);
    let options = QueryCursorOptions::new().progress_callback(&mut progress);
    let mut matches =
        cursor.matches_with_options(query, tree.root_node(), text.as_bytes(), options);
    while let Some(matched) = matches.next() {
        for capture in matched.captures {
            let bytes = capture.node.byte_range();
            let style = styles[capture.index as usize];
            found.push((
                bytes.start,
                std::cmp::Reverse(bytes.end),
                style.is_some(),
                matched.pattern_index,
                style,
            ));
        }
    }
}

/// Parses the text inside Markdown blocks, which has a grammar of its own. Only blocks inside
/// `range` are parsed, and none after the deadline.
fn inline_trees(syntax: &Syntax, range: &Range<usize>, deadline: Instant) -> Vec<Tree> {
    let mut parser = Parser::new();
    let language = tree_sitter_md::INLINE_LANGUAGE.into();
    let mut trees = Vec::new();
    if parser.set_language(&language).is_err() {
        return trees;
    }
    let mut waiting = vec![syntax.tree.root_node()];
    while let Some(node) = waiting.pop() {
        if until(deadline).is_break() {
            break;
        }
        if node.end_byte() <= range.start || node.start_byte() >= range.end {
            continue;
        }
        let mut walk = node.walk();
        if !matches!(node.kind(), "inline" | "pipe_table_cell") {
            waiting.extend(node.children(&mut walk));
            continue;
        }
        // Its named children are marks of the block, such as `>` at the start of a line.
        let mut ranges = Vec::new();
        let mut open = node.range();
        for child in node.named_children(&mut walk) {
            let mut before = open;
            (before.end_byte, before.end_point) = (child.start_byte(), child.start_position());
            ranges.push(before);
            (open.start_byte, open.start_point) = (child.end_byte(), child.end_position());
        }
        ranges.push(open);
        ranges.retain(|range| range.start_byte < range.end_byte);
        if !ranges.is_empty() && parser.set_included_ranges(&ranges).is_ok() {
            let text = syntax.text.as_bytes();
            let mut progress = |_: &_| until(deadline);
            let options = ParseOptions::new().progress_callback(&mut progress);
            let parsed = parser.parse_with_options(&mut |at, _| &text[at..], None, Some(options));
            // A parse that was stopped would go on with the next text.
            parser.reset();
            trees.extend(parsed);
        }
    }
    trees
}

/// The highlight queries, compiled once per language.
#[derive(Default)]
pub struct Styler {
    queries: HashMap<Language, Option<StyledQuery>>,
    inline: Option<StyledQuery>,
}

impl Styler {
    /// Styled, sorted, non-overlapping ranges inside `range`. Deeply nested text takes time in
    /// proportion to the square of its depth, so what is not found within `patience` has no style.
    pub fn styles(
        &mut self,
        syntax: &Syntax,
        range: Range<usize>,
        patience: Duration,
    ) -> Vec<(Range<usize>, Style)> {
        let language = syntax.language;
        let query = self
            .queries
            .entry(language)
            .or_insert_with(|| styled_query(&language.grammar(), &language.query()));
        let Some(query) = query else {
            return Vec::new();
        };
        if language == Language::Markdown && self.inline.is_none() {
            self.inline = styled_query(
                &tree_sitter_md::INLINE_LANGUAGE.into(),
                tree_sitter_md::HIGHLIGHT_QUERY_INLINE,
            );
        }
        // Compiling the queries happens once and does not count.
        let deadline = Instant::now() + patience;
        let mut found = Vec::new();
        let (tree, text) = (&syntax.tree, &syntax.text);
        capture(query, tree, text, range.clone(), deadline, &mut found);
        if let Some(query) = self
            .inline
            .as_ref()
            .filter(|_| language == Language::Markdown)
        {
            for tree in inline_trees(syntax, &range, deadline) {
                capture(query, &tree, text, range.clone(), deadline, &mut found);
            }
        }
        // Inner nodes paint over outer ones. For one node a style wins over none, because some
        // queries name every identifier last, and otherwise the later pattern wins.
        if language.earlier_pattern_wins() {
            found.sort_by_key(|&(start, end, styled, pattern, _)| {
                (start, end, styled, std::cmp::Reverse(pattern))
            });
        } else {
            found.sort_by_key(|&(start, end, styled, pattern, _)| (start, end, styled, pattern));
        }
        let mut painted = vec![None; range.len()];
        for (start, std::cmp::Reverse(end), _, _, style) in found {
            if until(deadline).is_break() {
                break;
            }
            let start = start.clamp(range.start, range.end) - range.start;
            let end = end.clamp(range.start, range.end) - range.start;
            painted[start..end.max(start)].fill(style);
        }
        let mut result: Vec<(Range<usize>, Style)> = Vec::new();
        for (at, style) in painted.into_iter().enumerate() {
            let Some(style) = style else { continue };
            let at = at + range.start;
            match result.last_mut() {
                Some((last, same)) if last.end == at && *same == style => last.end += 1,
                _ => result.push((at..at + 1, style)),
            }
        }
        result
    }
}

struct Job {
    document: usize,
    version: u64,
    language: Language,
    /// `None` when the document is closed.
    text: Option<String>,
}

struct Parsed {
    document: usize,
    version: u64,
    language: Language,
    syntax: Option<Syntax>,
}

struct State {
    requested: (u64, Language),
    /// The newest result, if it is for `requested`.
    current: Option<Syntax>,
}

/// Parses documents in the background and keeps only results for their newest version.
pub struct Highlighter {
    jobs: Sender<Job>,
    results: Receiver<Parsed>,
    documents: HashMap<usize, State>,
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::with_worker(|jobs, results| parse_jobs(&jobs, &results))
    }
}

impl Highlighter {
    fn with_worker(work: impl FnOnce(Receiver<Job>, Sender<Parsed>) + Send + 'static) -> Self {
        let (jobs, job_queue) = mpsc::channel();
        let (result_sender, results) = mpsc::channel();
        // The thread ends when `jobs` is dropped. Without a thread there are only no colors.
        let _ = thread::Builder::new()
            .name("nvide-syntax".to_owned())
            .spawn(move || work(job_queue, result_sender));
        Self {
            jobs,
            results,
            documents: HashMap::new(),
        }
    }

    /// Asks for a version in a language unless it was already asked for.
    pub fn request(
        &mut self,
        document: usize,
        version: u64,
        language: Language,
        text: impl FnOnce() -> String,
    ) {
        if self.documents.get(&document).map(|s| s.requested) == Some((version, language)) {
            return;
        }
        let job = Job {
            document,
            version,
            language,
            text: Some(text()),
        };
        if self.jobs.send(job).is_ok() {
            self.documents.insert(
                document,
                State {
                    requested: (version, language),
                    current: None,
                },
            );
        }
    }

    pub fn forget(&mut self, document: usize) {
        if let Some(State { requested, .. }) = self.documents.remove(&document) {
            // Without the thread there is nothing to forget.
            let _ = self.jobs.send(Job {
                document,
                version: requested.0,
                language: requested.1,
                text: None,
            });
        }
    }

    /// Waits up to `patience` for the requested version of `document`.
    pub fn wait(&mut self, document: usize, patience: Duration) -> Option<&Syntax> {
        let deadline = Instant::now() + patience;
        while self.is_pending(document) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.results.recv_timeout(left) {
                Ok(parsed) => self.accept(parsed),
                Err(_) => break,
            }
        }
        self.documents.get(&document)?.current.as_ref()
    }

    /// Whether the requested version is still being parsed.
    pub fn is_pending(&self, document: usize) -> bool {
        self.documents
            .get(&document)
            .is_some_and(|state| state.current.is_none())
    }

    fn accept(&mut self, parsed: Parsed) {
        let Some(state) = self.documents.get_mut(&parsed.document) else {
            return;
        };
        // An older parse that finishes late must not color newer text.
        if state.requested != (parsed.version, parsed.language) {
            return;
        }
        match parsed.syntax {
            Some(syntax) => state.current = Some(syntax),
            None => {
                self.documents.remove(&parsed.document);
            }
        }
    }
}

fn parse_jobs(jobs: &Receiver<Job>, results: &Sender<Parsed>) {
    let mut last: HashMap<usize, Syntax> = HashMap::new();
    while let Ok(job) = jobs.recv() {
        // Skip versions that are already out of date.
        let mut newest = vec![job];
        while let Ok(job) = jobs.try_recv() {
            newest.retain(|old| old.document != job.document);
            newest.push(job);
        }
        for job in newest {
            let previous = last.remove(&job.document);
            let Some(text) = job.text else {
                continue;
            };
            let syntax = Syntax::parse(job.language, text, previous);
            if let Some(syntax) = &syntax {
                last.insert(job.document, syntax.clone());
            }
            let parsed = Parsed {
                document: job.document,
                version: job.version,
                language: job.language,
                syntax,
            };
            if results.send(parsed).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn styled(language: Language, text: &str) -> Vec<(String, Style)> {
        let Some(syntax) = Syntax::parse(language, text.to_owned(), None) else {
            return Vec::new();
        };
        Styler::default()
            .styles(&syntax, 0..text.len(), LONG)
            .into_iter()
            .map(|(range, style)| (text[range].to_owned(), style))
            .collect()
    }

    fn golden(expected: &[(&str, Style)]) -> Vec<(String, Style)> {
        expected
            .iter()
            .map(|(t, s)| ((*t).to_owned(), *s))
            .collect()
    }

    #[test]
    fn rust_matches_its_golden_styles() {
        let text = "// é\n#[test]\nfn go(x: u8) -> Row {\n    x.len(\"a\\n\", 1);\n}\n";
        assert_eq!(
            styled(Language::Rust, text),
            golden(&[
                ("// é", Style::Comment),
                // Punctuation keeps the plain color even inside an attribute.
                ("#", Style::Attribute),
                ("test", Style::Attribute),
                ("fn", Style::Keyword),
                ("go", Style::Function),
                ("u8", Style::Type),
                ("Row", Style::Type),
                ("len", Style::Function),
                ("\"a", Style::String),
                ("\\n", Style::Constant),
                ("\"", Style::String),
                ("1", Style::Constant),
            ])
        );
    }

    /// One text for each language that has no test of its own.
    const SAMPLES: [(Language, &str); 8] = [
        (Language::TypeScript, "// c\ninterface Row { size: number }\nexport function go(x: Row): string {\n  return x.size > 1 ? `a${x}` : go(x);\n}\n"),
        (Language::Tsx, "const a = <Row size={1}>hi</Row>;\n"),
        (Language::JavaScript, "class A extends B { run() { return this.x + 'a\\n' + null; } }\n"),
        (Language::Python, "# c\n@wrap\ndef go(x: int) -> str:\n    return x.size + len('a') if None else 1\n"),
        (Language::Go, "// c\npackage main\n\ntype Row struct{ Size int }\n\nfunc run(x Row) string { return fmt.Sprint(x.Size, \"a\", 1, nil) }\n"),
        (Language::Json, "{\"a\": [1, true, \"b\\n\"]}\n"),
        (Language::Toml, "# c\n[a.b]\nkey = \"v\"\nn = 1\nt = true\n"),
        (Language::Markdown, "# Title\n\nSome `code` and [link](http://a.b).\n\n> *one\n> two*\n\n- item\n\n```rust\nfn a() {}\n```\n"),
    ];

    #[test]
    fn samples_match_their_golden_styles() {
        let expected: [&[(&str, Style)]; 8] = [
            &[
                ("// c", Style::Comment),
                ("interface", Style::Keyword),
                ("Row", Style::Type),
                ("size", Style::Property),
                ("number", Style::Type),
                ("export", Style::Keyword),
                ("function", Style::Keyword),
                ("go", Style::Function),
                ("Row", Style::Type),
                ("string", Style::Type),
                ("return", Style::Keyword),
                ("size", Style::Property),
                ("1", Style::Constant),
                ("`a", Style::String),
                ("`", Style::String),
                ("go", Style::Function),
            ],
            &[
                ("const", Style::Keyword),
                ("Row", Style::Type),
                ("size", Style::Attribute),
                ("1", Style::Constant),
                ("Row", Style::Type),
            ],
            &[
                ("class", Style::Keyword),
                ("A", Style::Type),
                ("extends", Style::Keyword),
                ("B", Style::Type),
                ("run", Style::Function),
                ("return", Style::Keyword),
                ("x", Style::Property),
                ("'a\\n'", Style::String),
                ("null", Style::Constant),
            ],
            &[
                ("# c", Style::Comment),
                ("@wrap", Style::Function),
                ("def", Style::Keyword),
                ("go", Style::Function),
                ("int", Style::Type),
                ("str", Style::Type),
                ("return", Style::Keyword),
                ("size", Style::Property),
                ("len", Style::Function),
                ("'a'", Style::String),
                ("if", Style::Keyword),
                ("None", Style::Constant),
                ("else", Style::Keyword),
                ("1", Style::Constant),
            ],
            &[
                ("// c", Style::Comment),
                ("package", Style::Keyword),
                ("type", Style::Keyword),
                ("Row", Style::Type),
                ("struct", Style::Keyword),
                ("Size", Style::Property),
                ("int", Style::Type),
                ("func", Style::Keyword),
                ("run", Style::Function),
                ("Row", Style::Type),
                ("string", Style::Type),
                ("return", Style::Keyword),
                ("Sprint", Style::Function),
                ("Size", Style::Property),
                ("\"a\"", Style::String),
                ("1", Style::Constant),
                ("nil", Style::Constant),
            ],
            &[
                ("\"a\"", Style::Property),
                ("1", Style::Constant),
                ("true", Style::Constant),
                ("\"b", Style::String),
                ("\\n", Style::Constant),
                ("\"", Style::String),
            ],
            &[
                ("# c", Style::Comment),
                ("a", Style::Type),
                ("b", Style::Type),
                ("key ", Style::Property),
                (" ", Style::Property),
                ("\"v\"", Style::String),
                ("n ", Style::Property),
                (" ", Style::Property),
                ("1", Style::Constant),
                ("t ", Style::Property),
                (" ", Style::Property),
                ("true", Style::Constant),
            ],
            &[
                ("Title", Style::Keyword),
                ("code", Style::String),
                ("link", Style::Property),
                ("http://a.b", Style::Property),
                ("rust\n", Style::String),
                ("\n", Style::String),
            ],
        ];
        for ((language, text), expected) in SAMPLES.into_iter().zip(expected) {
            assert_eq!(styled(language, text), golden(expected), "{language:?}");
        }
    }

    #[test]
    fn file_names_choose_the_language() {
        let of = |name| Language::of(Path::new(name));
        assert_eq!(of("a.tsx"), Some(Language::Tsx));
        assert_eq!(of("a.mjs"), Some(Language::JavaScript));
        assert_eq!(of("Cargo.toml"), Some(Language::Toml));
        assert_eq!(of("README.md"), Some(Language::Markdown));
        assert_eq!((of("Makefile"), of("a.txt")), (None, None));
    }

    #[test]
    fn lua_matches_its_golden_styles() {
        let text = "-- c\nlocal function f(a)\n  if a.b then return 'x' end\nend\nf(1)\n";
        assert_eq!(
            styled(Language::Lua, text),
            golden(&[
                ("-- c", Style::Comment),
                ("local", Style::Keyword),
                ("function", Style::Keyword),
                ("f", Style::Function),
                ("if", Style::Keyword),
                ("b", Style::Property),
                ("then", Style::Keyword),
                ("return", Style::Keyword),
                ("'x'", Style::String),
                ("end", Style::Keyword),
                ("end", Style::Keyword),
                ("f", Style::Function),
                ("1", Style::Constant),
            ])
        );
    }

    #[test]
    fn incremental_parses_equal_full_parses() {
        let rust = (Language::Rust, "fn a() { let é = \"β\"; }\n");
        for (language, sample) in SAMPLES.into_iter().chain([rust]) {
            let mut state = 7_u64;
            let mut text = sample.repeat(10);
            let mut syntax = Syntax::parse(language, text.clone(), None);
            for _ in 0..60 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let mut at = (state >> 33) as usize % (text.len() + 1);
                while !text.is_char_boundary(at) {
                    at -= 1;
                }
                if state >> 32 & 1 == 0 && at < text.len() {
                    text.remove(at);
                } else {
                    text.insert_str(at, ["\"", "é", "\n", "fn b() {}", "/*", "}"][at % 6]);
                }
                syntax = Syntax::parse(language, text.clone(), syntax);
                let full = Syntax::parse(language, text.clone(), None);
                let shape = |s: &Option<Syntax>| s.as_ref().map(|s| s.tree.root_node().to_sexp());
                assert!(shape(&syntax).is_some());
                assert_eq!(shape(&syntax), shape(&full), "{language:?}");
            }
        }
    }

    #[test]
    fn a_range_styles_only_itself() {
        let text = "/* long\ncomment */ fn x() {}".to_owned();
        let Some(syntax) = Syntax::parse(Language::Rust, text, None) else {
            unreachable!("the Rust grammar loads");
        };
        assert_eq!(
            Styler::default().styles(&syntax, 8..21, LONG),
            [(8..18, Style::Comment), (19..21, Style::Keyword)]
        );
        assert!(Styler::default().styles(&syntax, 3..3, LONG).is_empty());
    }

    #[test]
    fn hostile_text_gets_no_more_time_than_allowed() {
        for (language, part, count) in [
            (Language::Markdown, "**a *b ", 5_000),
            (Language::Json, "[", 40_000),
            (Language::Rust, "(", 40_000),
        ] {
            let text = part.repeat(count);
            let range = 0..text.len();
            let small = Syntax::parse(language, part.to_owned(), None);
            let (Some(small), Some(syntax)) = (small, Syntax::parse(language, text, None)) else {
                unreachable!("the grammar loads");
            };
            let mut styler = Styler::default();
            // Compiles the queries.
            styler.styles(&small, 0..1, LONG);
            let started = Instant::now();
            styler.styles(&syntax, range, Duration::from_millis(50));
            let took = started.elapsed();
            assert!(took < Duration::from_secs(1), "{language:?} took {took:?}");
        }
    }

    #[test]
    fn a_new_language_and_a_closed_document_reach_the_parser() {
        let (seen, jobs_seen) = mpsc::channel();
        let mut highlighter = Highlighter::with_worker(move |jobs, _| {
            while let Ok(job) = jobs.recv() {
                let _ = seen.send((job.language, job.text));
            }
        });
        let text = || "x".to_owned();
        highlighter.request(1, 1, Language::Lua, text);
        highlighter.request(1, 1, Language::Lua, text);
        highlighter.request(1, 1, Language::Rust, text);
        highlighter.forget(1);
        highlighter.forget(1);
        drop(highlighter);
        assert_eq!(
            jobs_seen.iter().collect::<Vec<_>>(),
            [
                (Language::Lua, Some(text())),
                (Language::Rust, Some(text())),
                (Language::Rust, None),
            ]
        );
    }

    #[test]
    fn a_late_result_for_old_text_is_discarded() {
        let (release, blocked) = mpsc::channel::<()>();
        // This worker finishes version 1 only after version 2 was requested.
        let mut highlighter = Highlighter::with_worker(move |jobs, results| {
            while let Ok(job) = jobs.recv() {
                let Some(text) = job.text else { continue };
                let _ = blocked.recv();
                let _ = results.send(Parsed {
                    document: job.document,
                    version: job.version,
                    language: job.language,
                    syntax: Syntax::parse(job.language, text, None),
                });
            }
        });
        let ask = |highlighter: &mut Highlighter, version, text: &str| {
            highlighter.request(1, version, Language::Rust, || text.to_owned());
        };
        ask(&mut highlighter, 1, "old");
        assert!(highlighter.wait(1, Duration::ZERO).is_none());
        ask(&mut highlighter, 2, "new");
        assert!(release.send(()).is_ok());
        assert!(highlighter.wait(1, Duration::from_millis(200)).is_none());
        assert!(highlighter.is_pending(1));
        assert!(release.send(()).is_ok());
        let current = highlighter.wait(1, Duration::from_secs(5));
        assert_eq!(current.map(|s| s.text.as_str()), Some("new"));
        assert!(!highlighter.is_pending(1));
        // A closed document's late result is dropped as well.
        ask(&mut highlighter, 3, "gone");
        highlighter.forget(1);
        assert!(release.send(()).is_ok());
        assert!(highlighter.wait(1, Duration::from_millis(50)).is_none());
    }
}
