//! Incremental Tree-sitter highlighting on a background thread.

use std::{
    collections::HashMap,
    ops::Range,
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};
use tree_sitter::{InputEdit, Parser, Point, Query, QueryCursor, StreamingIterator, Tree};

/// Larger files are shown without colors, because every edit copies the text to the parser.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Language {
    Rust,
    Lua,
}

impl Language {
    pub fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "lua" => Some(Self::Lua),
            _ => None,
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Lua => tree_sitter_lua::LANGUAGE.into(),
        }
    }

    fn query(self) -> &'static str {
        match self {
            Self::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY,
            Self::Lua => tree_sitter_lua::HIGHLIGHTS_QUERY,
        }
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
        Some(match capture.split('.').next()? {
            "attribute" | "label" | "preproc" => Self::Attribute,
            "comment" => Self::Comment,
            "boolean" | "constant" | "escape" | "number" => Self::Constant,
            "function" | "method" => Self::Function,
            "conditional" | "keyword" | "repeat" => Self::Keyword,
            "field" | "property" => Self::Property,
            "string" => Self::String,
            "constructor" | "type" => Self::Type,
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

/// The highlight queries, compiled once per language.
#[derive(Default)]
pub struct Styler {
    queries: HashMap<Language, Option<StyledQuery>>,
}

impl Styler {
    /// Styled, sorted, non-overlapping ranges inside `range`.
    pub fn styles(&mut self, syntax: &Syntax, range: Range<usize>) -> Vec<(Range<usize>, Style)> {
        let language = syntax.language;
        let query = self.queries.entry(language).or_insert_with(|| {
            let query = Query::new(&language.grammar(), language.query()).ok()?;
            let styles = query.capture_names().iter().map(|n| Style::of(n)).collect();
            Some((query, styles))
        });
        let Some((query, styles)) = query else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(range.clone());
        let mut matches = cursor.matches(query, syntax.tree.root_node(), syntax.text.as_bytes());
        while let Some(matched) = matches.next() {
            for capture in matched.captures {
                let bytes = capture.node.byte_range();
                found.push((
                    bytes.start,
                    std::cmp::Reverse(bytes.end),
                    matched.pattern_index,
                    styles[capture.index as usize],
                ));
            }
        }
        // Inner nodes paint over outer ones, and later patterns over earlier ones.
        found.sort_by_key(|&(start, end, pattern, _)| (start, end, pattern));
        let mut painted = vec![None; range.len()];
        for (start, std::cmp::Reverse(end), _, style) in found {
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
    text: String,
}

struct Parsed {
    document: usize,
    version: u64,
    syntax: Option<Syntax>,
}

struct State {
    requested: u64,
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

    /// Asks for a version unless it was already asked for.
    pub fn request(
        &mut self,
        document: usize,
        version: u64,
        language: Language,
        text: impl FnOnce() -> String,
    ) {
        if self.documents.get(&document).map(|s| s.requested) == Some(version) {
            return;
        }
        let job = Job {
            document,
            version,
            language,
            text: text(),
        };
        if self.jobs.send(job).is_ok() {
            self.documents.insert(
                document,
                State {
                    requested: version,
                    current: None,
                },
            );
        }
    }

    pub fn forget(&mut self, document: usize) {
        self.documents.remove(&document);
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
        if state.requested != parsed.version {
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
            let syntax = Syntax::parse(job.language, job.text, last.remove(&job.document));
            if let Some(syntax) = &syntax {
                last.insert(job.document, syntax.clone());
            }
            let parsed = Parsed {
                document: job.document,
                version: job.version,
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

    fn styled(language: Language, text: &str) -> Vec<(String, Style)> {
        let Some(syntax) = Syntax::parse(language, text.to_owned(), None) else {
            return Vec::new();
        };
        Styler::default()
            .styles(&syntax, 0..text.len())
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
        let mut state = 7_u64;
        let mut text = "fn a() { let é = \"β\"; }\n".repeat(20);
        let mut syntax = Syntax::parse(Language::Rust, text.clone(), None);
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
            syntax = Syntax::parse(Language::Rust, text.clone(), syntax);
            let full = Syntax::parse(Language::Rust, text.clone(), None);
            let shape = |s: &Option<Syntax>| s.as_ref().map(|s| s.tree.root_node().to_sexp());
            assert!(shape(&syntax).is_some());
            assert_eq!(shape(&syntax), shape(&full));
        }
    }

    #[test]
    fn a_range_styles_only_itself() {
        let text = "/* long\ncomment */ fn x() {}".to_owned();
        let Some(syntax) = Syntax::parse(Language::Rust, text, None) else {
            unreachable!("the Rust grammar loads");
        };
        assert_eq!(
            Styler::default().styles(&syntax, 8..21),
            [(8..18, Style::Comment), (19..21, Style::Keyword)]
        );
        assert!(Styler::default().styles(&syntax, 3..3).is_empty());
    }

    #[test]
    fn a_late_result_for_old_text_is_discarded() {
        let (release, blocked) = mpsc::channel::<()>();
        // This worker finishes version 1 only after version 2 was requested.
        let mut highlighter = Highlighter::with_worker(move |jobs, results| {
            while let Ok(job) = jobs.recv() {
                let _ = blocked.recv();
                let _ = results.send(Parsed {
                    document: job.document,
                    version: job.version,
                    syntax: Syntax::parse(job.language, job.text, None),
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
