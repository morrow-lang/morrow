//! Linear-time regular expressions for `std.regex` (`Regex.is_match`, `Regex.find`).
//!
//! A pattern is parsed (group nesting at most [`REGEX_MAX_DEPTH`]) into a small syntax tree
//! and compiled into a flat Thompson NFA. Matching simulates the NFA over the text with two
//! thread lists and a generation-stamped visit array, so every text position costs at most
//! `O(states)` work: there is no backtracking and no recursion over the input.
//!
//! Supported syntax: Unicode scalar literals, `.` (any scalar except `\n`), `^` and `$`
//! (start and end of the whole text), classes `[a-z_]` / `[^...]`, the ASCII shorthands
//! `\d \D \w \W \s \S`, escaped ASCII punctuation (`\.`, `\*`, `\\`, ...), the control
//! escapes `\n \t \r`, grouping `(...)`, alternation `|`, and the quantifiers `? * +`.
//! Backreferences, lookaround, `(?` group syntax, and counted repetition `{m,n}` are
//! rejected with an error message.
//!
//! `find` reports the leftmost match and, among matches starting there, the longest one.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use morrow_core::costs::{REGEX_MAX_DEPTH, REGEX_MAX_PATTERN_BYTES};

/// ASCII shorthand class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Perl {
    /// `\d`: `[0-9]`.
    Digit,
    /// `\w`: `[0-9A-Za-z_]`.
    Word,
    /// `\s`: `[\t\n\x0B\x0C\r ]`.
    Space,
}

impl Perl {
    const fn matches(self, c: char) -> bool {
        match self {
            Self::Digit => c.is_ascii_digit(),
            Self::Word => c.is_ascii_alphanumeric() || c == '_',
            Self::Space => matches!(c, '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' '),
        }
    }
}

/// One member of a bracketed class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClassItem {
    /// Inclusive scalar range (a single scalar is `lo == hi`).
    Range(char, char),
    /// Shorthand class, negated when the flag is set (`\D` inside `[...]`).
    Perl(Perl, bool),
}

impl ClassItem {
    const fn matches(self, c: char) -> bool {
        match self {
            Self::Range(lo, hi) => lo <= c && c <= hi,
            Self::Perl(p, negated) => p.matches(c) != negated,
        }
    }
}

/// What a consuming NFA state accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Matcher {
    Literal(char),
    /// `.`: any scalar except `\n`.
    AnyButNewline,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
}

impl Matcher {
    fn matches(&self, c: char) -> bool {
        match self {
            Self::Literal(l) => *l == c,
            Self::AnyButNewline => c != '\n',
            Self::Class { negated, items } => items.iter().any(|i| i.matches(c)) != *negated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Repeat {
    /// `?`
    ZeroOrOne,
    /// `*`
    ZeroOrMore,
    /// `+`
    OneOrMore,
}

/// Parsed pattern syntax.
#[derive(Debug)]
enum Node {
    Char(Matcher),
    Start,
    End,
    Concat(Vec<Self>),
    Alt(Vec<Self>),
    Repeat(Box<Self>, Repeat),
}

/// Flat Thompson NFA state. `usize` fields are state indices.
#[derive(Debug, Clone)]
enum State {
    Char(Matcher, usize),
    Split(usize, usize),
    AssertStart(usize),
    AssertEnd(usize),
    Match,
}

/// A compiled pattern.
#[derive(Debug)]
pub struct Regex {
    states: Vec<State>,
    start: usize,
}

// ---------------------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------------------

struct Parser<'p> {
    pattern: &'p str,
    pos: usize,
}

fn err(msg: &str, at: usize) -> String {
    format!("invalid regex at byte {at}: {msg}")
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.pattern.get(self.pos..)?.chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos = self.pos.saturating_add(c.len_utf8());
        Some(c)
    }

    /// `alt := concat ('|' concat)*`
    fn parse_alt(&mut self, depth: usize) -> Result<Node, String> {
        let mut branches = Vec::new();
        branches.push(self.parse_concat(depth)?);
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_concat(depth)?);
        }
        if branches.len() == 1
            && let Some(only) = branches.pop()
        {
            return Ok(only);
        }
        Ok(Node::Alt(branches))
    }

    /// `concat := repeat*` (stops before `|`, `)`, or the end).
    fn parse_concat(&mut self, depth: usize) -> Result<Node, String> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            items.push(self.parse_repeat(depth)?);
        }
        Ok(Node::Concat(items))
    }

    /// `repeat := atom ('?' | '*' | '+')?`
    fn parse_repeat(&mut self, depth: usize) -> Result<Node, String> {
        let at = self.pos;
        let atom = self.parse_atom(depth)?;
        let kind = match self.peek() {
            Some('?') => Repeat::ZeroOrOne,
            Some('*') => Repeat::ZeroOrMore,
            Some('+') => Repeat::OneOrMore,
            _ => return Ok(atom),
        };
        if matches!(atom, Node::Start | Node::End) {
            return Err(err("quantifier applied to an anchor", at));
        }
        self.bump();
        if let Some(q @ ('?' | '*' | '+')) = self.peek() {
            return Err(err(&format!("nested quantifier `{q}`"), self.pos));
        }
        Ok(Node::Repeat(Box::new(atom), kind))
    }

    fn parse_atom(&mut self, depth: usize) -> Result<Node, String> {
        let at = self.pos;
        let Some(c) = self.bump() else {
            return Err(err("unexpected end of pattern", at));
        };
        match c {
            '(' => {
                if self.peek() == Some('?') {
                    let rest = self.pattern.get(self.pos..).unwrap_or("");
                    let msg = if rest.starts_with("?=")
                        || rest.starts_with("?!")
                        || rest.starts_with("?<=")
                        || rest.starts_with("?<!")
                    {
                        "lookaround is not supported"
                    } else {
                        "`(?` group syntax is not supported"
                    };
                    return Err(err(msg, at));
                }
                let inner_depth = depth.saturating_add(1);
                if inner_depth > REGEX_MAX_DEPTH {
                    return Err(err(
                        &format!("groups nest deeper than {REGEX_MAX_DEPTH} levels"),
                        at,
                    ));
                }
                let inner = self.parse_alt(inner_depth)?;
                if self.bump() != Some(')') {
                    return Err(err("unclosed group `(`", at));
                }
                Ok(inner)
            }
            ')' => Err(err("unmatched `)`", at)),
            '?' | '*' | '+' => Err(err(&format!("quantifier `{c}` has nothing to repeat"), at)),
            '{' => Err(err("counted repetition `{m,n}` is not supported", at)),
            '[' => self.parse_class(at),
            '.' => Ok(Node::Char(Matcher::AnyButNewline)),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '\\' => Ok(Node::Char(match self.parse_escape(at)? {
                Escape::Literal(l) => Matcher::Literal(l),
                Escape::Perl(p, negated) => Matcher::Class {
                    negated: false,
                    items: alloc::vec![ClassItem::Perl(p, negated)],
                },
            })),
            other => Ok(Node::Char(Matcher::Literal(other))),
        }
    }

    /// Parse the escape after a `\` that started at byte `at`.
    fn parse_escape(&mut self, at: usize) -> Result<Escape, String> {
        let Some(c) = self.bump() else {
            return Err(err("trailing backslash", at));
        };
        Ok(match c {
            'd' => Escape::Perl(Perl::Digit, false),
            'D' => Escape::Perl(Perl::Digit, true),
            'w' => Escape::Perl(Perl::Word, false),
            'W' => Escape::Perl(Perl::Word, true),
            's' => Escape::Perl(Perl::Space, false),
            'S' => Escape::Perl(Perl::Space, true),
            'n' => Escape::Literal('\n'),
            't' => Escape::Literal('\t'),
            'r' => Escape::Literal('\r'),
            '1'..='9' => return Err(err("backreferences are not supported", at)),
            p if p.is_ascii_punctuation() => Escape::Literal(p),
            other => return Err(err(&format!("unsupported escape `\\{other}`"), at)),
        })
    }

    /// Parse a bracketed class whose `[` started at byte `at`.
    fn parse_class(&mut self, at: usize) -> Result<Node, String> {
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut items = Vec::new();
        loop {
            let item_at = self.pos;
            let Some(c) = self.bump() else {
                return Err(err("unclosed character class `[`", at));
            };
            let lo = match c {
                ']' if items.is_empty() => return Err(err("empty character class", at)),
                ']' => break,
                '\\' => match self.parse_escape(item_at)? {
                    Escape::Literal(l) => l,
                    Escape::Perl(p, neg) => {
                        items.push(ClassItem::Perl(p, neg));
                        continue;
                    }
                },
                '[' => return Err(err("nested `[` in a class must be escaped", item_at)),
                other => other,
            };
            // `a-z` is a range; a `-` right before `]` is a literal.
            let is_range = self.peek() == Some('-')
                && self
                    .pattern
                    .get(self.pos.saturating_add(1)..)
                    .and_then(|r| r.chars().next())
                    .is_some_and(|n| n != ']');
            if !is_range {
                items.push(ClassItem::Range(lo, lo));
                continue;
            }
            self.bump();
            let hi_at = self.pos;
            let hi = match self.bump() {
                Some('\\') => match self.parse_escape(hi_at)? {
                    Escape::Literal(l) => l,
                    Escape::Perl(..) => {
                        return Err(err("a shorthand class cannot end a range", hi_at));
                    }
                },
                Some('[') => return Err(err("nested `[` in a class must be escaped", hi_at)),
                Some(h) => h,
                None => return Err(err("unclosed character class `[`", at)),
            };
            if hi < lo {
                return Err(err(&format!("invalid class range `{lo}-{hi}`"), item_at));
            }
            items.push(ClassItem::Range(lo, hi));
        }
        Ok(Node::Char(Matcher::Class { negated, items }))
    }
}

enum Escape {
    Literal(char),
    Perl(Perl, bool),
}

// ---------------------------------------------------------------------------------------
// Compilation
// ---------------------------------------------------------------------------------------

/// Compile `node` so that it continues at state `next`; returns its entry state.
///
/// Builds back to front, so recursion follows only the syntax tree, whose depth is bounded
/// by the group nesting limit.
fn emit(states: &mut Vec<State>, node: Node, next: usize) -> usize {
    match node {
        Node::Char(m) => push(states, State::Char(m, next)),
        Node::Start => push(states, State::AssertStart(next)),
        Node::End => push(states, State::AssertEnd(next)),
        Node::Concat(items) => items
            .into_iter()
            .rev()
            .fold(next, |cont, item| emit(states, item, cont)),
        Node::Alt(branches) => {
            let mut entries: Vec<usize> = branches
                .into_iter()
                .map(|b| emit(states, b, next))
                .collect();
            let Some(mut entry) = entries.pop() else {
                return next;
            };
            while let Some(prev) = entries.pop() {
                entry = push(states, State::Split(prev, entry));
            }
            entry
        }
        Node::Repeat(body, Repeat::ZeroOrOne) => {
            let body = emit(states, *body, next);
            push(states, State::Split(body, next))
        }
        Node::Repeat(body, kind) => {
            // The loop state is patched once the body (which jumps back to it) exists.
            let looper = push(states, State::Split(next, next));
            let body = emit(states, *body, looper);
            if let Some(slot) = states.get_mut(looper) {
                *slot = State::Split(body, next);
            }
            if kind == Repeat::OneOrMore {
                body
            } else {
                looper
            }
        }
    }
}

fn push(states: &mut Vec<State>, state: State) -> usize {
    let idx = states.len();
    states.push(state);
    idx
}

/// Parse and compile `pattern`, or describe why it is not a supported regex.
pub fn compile(pattern: &str) -> Result<Regex, String> {
    if pattern.len() > REGEX_MAX_PATTERN_BYTES {
        return Err(format!(
            "invalid regex: pattern is {} bytes, the limit is {REGEX_MAX_PATTERN_BYTES}",
            pattern.len()
        ));
    }
    let mut parser = Parser { pattern, pos: 0 };
    let node = parser.parse_alt(0)?;
    if parser.pos < pattern.len() {
        // `parse_alt` at depth 0 only stops early at an unmatched `)`.
        return Err(err("unmatched `)`", parser.pos));
    }
    let mut states = Vec::new();
    let matched = push(&mut states, State::Match);
    let start = emit(&mut states, node, matched);
    // Every pattern byte emits at most one state, plus the `Match` state.
    if states.len() > pattern.len().saturating_mul(2).saturating_add(4) {
        return Err(String::from("invalid regex: NFA state bound exceeded"));
    }
    Ok(Regex { states, start })
}

// ---------------------------------------------------------------------------------------
// Matching
// ---------------------------------------------------------------------------------------

/// Thread lists and per-state visit stamps for one simulation.
struct Sim<'r> {
    states: &'r [State],
    /// Generation in which each state was last added; first visit per generation wins.
    seen: Vec<usize>,
    generation: usize,
    /// Explicit epsilon-closure work stack (no recursion).
    work: Vec<usize>,
    text_len: usize,
}

impl<'r> Sim<'r> {
    fn new(re: &'r Regex, text_len: usize) -> Self {
        Self {
            states: &re.states,
            seen: alloc::vec![0; re.states.len()],
            generation: 0,
            work: Vec::new(),
            text_len,
        }
    }

    const fn next_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Add the epsilon closure of `state` at text position `pos` to `list` as threads that
    /// began at `start`. Returns `true` if the closure reaches `Match`.
    fn add(
        &mut self,
        list: &mut Vec<(usize, usize)>,
        state: usize,
        start: usize,
        pos: usize,
    ) -> bool {
        let mut matched = false;
        self.work.push(state);
        while let Some(s) = self.work.pop() {
            let Some(stamp) = self.seen.get_mut(s) else {
                continue;
            };
            if *stamp == self.generation {
                continue;
            }
            *stamp = self.generation;
            match self.states.get(s) {
                Some(State::Char(..)) => list.push((s, start)),
                Some(State::Split(a, b)) => {
                    // Push `b` first so `a` is explored first (order is not semantic).
                    self.work.push(*b);
                    self.work.push(*a);
                }
                Some(State::AssertStart(n)) if pos == 0 => self.work.push(*n),
                Some(State::AssertEnd(n)) if pos == self.text_len => self.work.push(*n),
                Some(State::Match) => matched = true,
                _ => {}
            }
        }
        matched
    }

    /// Advance every thread in `clist` over `c`, adding survivors (in order) at `pos`.
    /// Threads starting after `max_start` are dropped. Returns the starts that matched.
    fn step(
        &mut self,
        clist: &[(usize, usize)],
        nlist: &mut Vec<(usize, usize)>,
        c: char,
        pos: usize,
        max_start: Option<usize>,
    ) -> Option<usize> {
        let mut first_match = None;
        for &(s, start) in clist {
            if max_start.is_some_and(|m| start > m) {
                continue;
            }
            if let Some(State::Char(m, next)) = self.states.get(s)
                && m.matches(c)
                && self.add(nlist, *next, start, pos)
                && first_match.is_none()
            {
                first_match = Some(start);
            }
        }
        first_match
    }
}

impl Regex {
    /// Whether the pattern matches anywhere in `text`.
    pub fn is_match(&self, text: &str) -> bool {
        let mut sim = Sim::new(self, text.len());
        let mut clist = Vec::new();
        let mut nlist = Vec::new();
        sim.next_generation();
        if sim.add(&mut clist, self.start, 0, 0) {
            return true;
        }
        for (i, c) in text.char_indices() {
            let pos = i.saturating_add(c.len_utf8());
            sim.next_generation();
            nlist.clear();
            if sim.step(&clist, &mut nlist, c, pos, None).is_some()
                || sim.add(&mut nlist, self.start, pos, pos)
            {
                return true;
            }
            mem::swap(&mut clist, &mut nlist);
        }
        false
    }

    /// Leftmost-longest match starting the search at byte `from`, as `(start, end)`.
    ///
    /// `from` must be a char boundary of `text`; otherwise there is no match.
    pub fn find_at(&self, text: &str, from: usize) -> Option<(usize, usize)> {
        let rest = text.get(from..)?;
        let mut sim = Sim::new(self, text.len());
        let mut clist = Vec::new();
        let mut nlist = Vec::new();
        let mut best: Option<(usize, usize)> = None;
        // Lists stay ordered by start offset (older threads first, the new start last), so
        // the first visit of a state carries its smallest start.
        sim.next_generation();
        if sim.add(&mut clist, self.start, from, from) {
            best = Some((from, from));
        }
        for (i, c) in rest.char_indices() {
            if clist.is_empty() && best.is_some() {
                break;
            }
            let pos = from.saturating_add(i).saturating_add(c.len_utf8());
            sim.next_generation();
            nlist.clear();
            let max_start = best.map(|(s, _)| s);
            if let Some(start) = sim.step(&clist, &mut nlist, c, pos, max_start) {
                // An earlier start always wins; the same start extends to a longer end.
                if best.is_none_or(|(s, e)| start < s || (start == s && pos > e)) {
                    best = Some((start, pos));
                }
            }
            if best.is_none() && sim.add(&mut nlist, self.start, pos, pos) {
                best = Some((pos, pos));
            }
            mem::swap(&mut clist, &mut nlist);
        }
        best
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::unwrap_used, clippy::panic)] // test helpers
mod tests {
    use super::*;

    fn find(pattern: &str, text: &str) -> Option<(usize, usize)> {
        compile(pattern).unwrap().find_at(text, 0)
    }

    fn is_match(pattern: &str, text: &str) -> bool {
        compile(pattern).unwrap().is_match(text)
    }

    fn error(pattern: &str) -> String {
        compile(pattern).unwrap_err()
    }

    #[test]
    fn literals_dot_and_anchors() {
        assert!(is_match("abc", "xxabcxx"));
        assert!(!is_match("abd", "xxabcxx"));
        assert!(is_match("", ""));
        assert!(is_match("", "abc"));
        assert!(is_match("a.c", "abc"));
        assert!(!is_match("a.c", "a\nc"));
        assert!(is_match("^abc$", "abc"));
        assert!(!is_match("^abc$", "abcd"));
        assert!(!is_match("^abc$", "xabc"));
        assert!(!is_match("abc$", "abc\n"));
        assert!(is_match("^$", ""));
        assert!(!is_match("b^", "ab"));
        assert_eq!(find("^", "abc"), Some((0, 0)));
        assert_eq!(find("$", "abc"), Some((3, 3)));
    }

    #[test]
    fn classes_and_shorthands() {
        assert!(is_match("^[abc]+$", "cabbac"));
        assert!(!is_match("^[abc]+$", "cabxbac"));
        assert!(is_match("^[a-z0-9_]+$", "snake_case_9"));
        assert!(is_match("^[^0-9]+$", "abc"));
        assert!(!is_match("^[^0-9]+$", "ab1"));
        assert!(is_match(r"^[\]\-\\]+$", r"]-\"));
        assert!(is_match(r"^[a-]+$", "a-a"));
        assert!(is_match(r"^[\d\s]+$", "1 2\t3\n"));
        assert!(is_match(r"^[\D]+$", "abc"));
        assert!(is_match(r"^[\n\t\r]+$", "\n\t\r"));
        assert!(is_match(r"^\d+$", "0123456789"));
        assert!(!is_match(r"\d", "abc"));
        assert!(is_match(r"^\D+$", "abc"));
        assert!(is_match(r"^\w+$", "Az_09"));
        assert!(!is_match(r"\w", "-+ "));
        assert!(is_match(r"^\W+$", "-+ "));
        assert!(is_match("^\\s+$", " \t\n\r\u{0B}\u{0C}"));
        assert!(is_match(r"^\S+$", "abc"));
        assert!(!is_match(r"\S", " \n"));
    }

    #[test]
    fn escapes_alternation_groups_and_quantifiers() {
        assert!(is_match(
            r"^\.\*\+\?\(\)\[\]\{\}\|\^\$\\$",
            r".*+?()[]{}|^$\"
        ));
        assert!(is_match(r"^a\nb\tc\rd$", "a\nb\tc\rd"));
        assert!(is_match("^(cat|dog)s?$", "dogs"));
        assert!(is_match("^(cat|dog)s?$", "cat"));
        assert!(!is_match("^(cat|dog)s?$", "cow"));
        assert!(is_match("^a|b$", "ax"));
        assert!(is_match("^(ab)+$", "ababab"));
        assert!(!is_match("^(ab)+$", ""));
        assert!(is_match("^(ab)*$", ""));
        assert!(is_match("^colou?r$", "color"));
        assert!(is_match("^(|a)$", ""));
        assert!(is_match("^(a|)$", "a"));
        assert!(is_match("^()+$", ""));
        assert!(is_match("^(a*)*$", "aaa"));
        assert!(is_match("^((((((a))))))$", "a"));
    }

    #[test]
    fn unicode_scalars() {
        assert!(is_match("^.$", "é"));
        assert!(is_match("^..$", "日本"));
        assert!(is_match("^[α-ω]+$", "λογος"));
        assert!(is_match("^[^a]$", "🎉"));
        assert_eq!(find("本", "日本語"), Some((3, 6)));
        assert_eq!(find("é+", "caféé!"), Some((3, 7)));
        assert!(!is_match(r"\w", "é"));
    }

    #[test]
    fn leftmost_then_longest() {
        assert_eq!(find("a+", "baaab"), Some((1, 4)));
        assert_eq!(find("a|ab", "xab"), Some((1, 3)));
        assert_eq!(find("ab|a", "xab"), Some((1, 3)));
        assert_eq!(find("abcd|bc", "abcd"), Some((0, 4)));
        assert_eq!(find("bc|abcd", "abce"), Some((1, 3)));
        assert_eq!(find("a*", "bbb"), Some((0, 0)));
        assert_eq!(find("x*", ""), Some((0, 0)));
        assert_eq!(find("(a|ab)(c|bcd)", "abcd"), Some((0, 4)));
        assert_eq!(find("[0-9]+", "v12.345"), Some((1, 3)));
        assert_eq!(find("q", "abc"), None);
        assert_eq!(find("a.*b", "xaxbxbx"), Some((1, 6)));
    }

    #[test]
    fn find_from_offset() {
        let re = compile("[0-9]+").unwrap();
        assert_eq!(re.find_at("a1b22c333", 0), Some((1, 2)));
        assert_eq!(re.find_at("a1b22c333", 2), Some((3, 5)));
        assert_eq!(re.find_at("a1b22c333", 4), Some((4, 5)));
        assert_eq!(re.find_at("a1b22c333", 9), None);
        assert_eq!(re.find_at("a1b22c333", 10), None);
        // `^` is the start of the whole text, not of the search.
        assert_eq!(compile("^a").unwrap().find_at("aa", 1), None);
        assert_eq!(compile("a$").unwrap().find_at("aa", 1), Some((1, 2)));
        assert_eq!(compile("").unwrap().find_at("ab", 2), Some((2, 2)));
        // Not a char boundary.
        assert_eq!(compile("").unwrap().find_at("é", 1), None);
    }

    #[test]
    fn pathological_patterns_stay_linear() {
        let text = "a".repeat(60);
        assert!(is_match("^(a+)+$", &text));
        assert!(!is_match("^(a+)+$", &(text.clone() + "!")));
        assert!(!is_match("^(a|a)*b$", &text));
        assert!(!is_match("^(a*)*(a?)*b$", &text));
        let long = "a".repeat(20_000);
        assert_eq!(find("(a*)*b|a", &long), Some((0, 1)));
        assert!(!is_match("(x+x+)+y", &"x".repeat(5_000)));
    }

    #[test]
    fn invalid_patterns_are_errors() {
        for (pattern, needle) in [
            ("(ab", "unclosed group"),
            ("ab)", "unmatched `)`"),
            ("[ab", "unclosed character class"),
            ("[]", "empty character class"),
            ("*a", "nothing to repeat"),
            ("a|+", "nothing to repeat"),
            ("(?:a)", "`(?` group syntax"),
            ("a**", "nested quantifier"),
            ("a+?", "nested quantifier"),
            ("^*", "anchor"),
            (r"(a)\1", "backreferences"),
            ("(?=a)", "lookaround"),
            ("(?!a)", "lookaround"),
            ("(?<=a)b", "lookaround"),
            ("a{2,3}", "counted repetition"),
            ("a{2}", "counted repetition"),
            ("[z-a]", "invalid class range"),
            (r"[a-\d]", "shorthand class cannot end a range"),
            (r"\q", "unsupported escape"),
            (r"\é", "unsupported escape"),
            ("ab\\", "trailing backslash"),
        ] {
            let msg = error(pattern);
            assert!(msg.contains(needle), "{pattern:?}: {msg}");
            assert!(msg.starts_with("invalid regex"), "{pattern:?}: {msg}");
        }
    }

    #[test]
    fn limits_on_length_and_depth() {
        let ok = "(".repeat(REGEX_MAX_DEPTH) + &")".repeat(REGEX_MAX_DEPTH);
        assert!(compile(&ok).is_ok());
        let deep = "(".repeat(REGEX_MAX_DEPTH + 1) + &")".repeat(REGEX_MAX_DEPTH + 1);
        assert!(error(&deep).contains("deeper than 32"));
        let max = "a".repeat(REGEX_MAX_PATTERN_BYTES);
        assert!(compile(&max).is_ok());
        let long = "a".repeat(REGEX_MAX_PATTERN_BYTES + 1);
        assert!(error(&long).contains("1025 bytes"));
        // Nesting beyond the limit is rejected after at most 33 levels of parsing.
        let deeper = "(".repeat(1000);
        assert!(error(&deeper).contains("deeper than 32"));
    }

    #[test]
    fn state_count_is_bounded_by_pattern_bytes() {
        for pattern in [
            "",
            "a",
            "a*",
            "(a|b|c)+",
            "^[a-z]?$",
            "((a*)*)*",
            "a|b|c|d|e|f",
        ] {
            let re = compile(pattern).unwrap();
            assert!(
                re.states.len() <= pattern.len() * 2 + 4,
                "{pattern}: {}",
                re.states.len()
            );
        }
    }

    // -- Differential check against a set-based reference over the same syntax tree ------

    use alloc::collections::BTreeSet;

    /// Every char index where `node` can end when it starts at char index `pos`.
    fn ends(node: &Node, text: &[char], pos: usize) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        match node {
            Node::Char(m) => {
                if text.get(pos).is_some_and(|&c| m.matches(c)) {
                    out.insert(pos + 1);
                }
            }
            Node::Start => {
                if pos == 0 {
                    out.insert(pos);
                }
            }
            Node::End => {
                if pos == text.len() {
                    out.insert(pos);
                }
            }
            Node::Concat(items) => {
                out.insert(pos);
                for item in items {
                    out = out.iter().flat_map(|&p| ends(item, text, p)).collect();
                }
            }
            Node::Alt(branches) => {
                for b in branches {
                    out.extend(ends(b, text, pos));
                }
            }
            Node::Repeat(body, kind) => {
                let mut frontier: Vec<usize> = match kind {
                    Repeat::OneOrMore => ends(body, text, pos).into_iter().collect(),
                    _ => alloc::vec![pos],
                };
                out.extend(frontier.iter().copied());
                if *kind == Repeat::ZeroOrOne {
                    out.extend(ends(body, text, pos));
                    return out;
                }
                while let Some(p) = frontier.pop() {
                    for e in ends(body, text, p) {
                        if out.insert(e) {
                            frontier.push(e);
                        }
                    }
                }
            }
        }
        out
    }

    fn reference_find(pattern: &str, text: &str, from: usize) -> Option<(usize, usize)> {
        let node = Parser { pattern, pos: 0 }.parse_alt(0).unwrap();
        let chars: Vec<char> = text.chars().collect();
        let byte_at = |ci: usize| text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b);
        let from_ci = text.get(..from)?.chars().count();
        (from_ci..=chars.len()).find_map(|s| {
            let end = ends(&node, &chars, s).into_iter().max()?;
            Some((byte_at(s), byte_at(end)))
        })
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }

        fn pattern(&mut self, depth: u32) -> String {
            let mut out = String::new();
            for _ in 0..=self.below(3) {
                let atom = match self.below(if depth > 2 { 8 } else { 10 }) {
                    0 | 1 => String::from("a"),
                    2 => String::from("b"),
                    3 => String::from("."),
                    4 => String::from("[ab]"),
                    5 => String::from("[^a]"),
                    6 => String::from("^"),
                    7 => String::from("$"),
                    _ => format!("({})", self.pattern(depth + 1)),
                };
                out.push_str(&atom);
                if !matches!(atom.as_str(), "^" | "$") {
                    match self.below(6) {
                        0 => out.push('?'),
                        1 => out.push('*'),
                        2 => out.push('+'),
                        _ => {}
                    }
                }
            }
            if self.below(4) == 0 {
                out.push('|');
                out.push_str(&self.pattern(depth + 1));
            }
            out
        }

        fn text(&mut self) -> String {
            (0..self.below(7))
                .map(|_| ['a', 'b', 'é'][usize::try_from(self.below(3)).unwrap()])
                .collect()
        }
    }

    #[test]
    fn nfa_matches_reference_semantics() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for _ in 0..3000 {
            let pattern = rng.pattern(0);
            let re = compile(&pattern).unwrap_or_else(|e| panic!("{pattern}: {e}"));
            for _ in 0..4 {
                let text = rng.text();
                let expected_any = reference_find(&pattern, &text, 0).is_some();
                assert_eq!(re.is_match(&text), expected_any, "{pattern:?} on {text:?}");
                for from in 0..=text.len() {
                    assert_eq!(
                        re.find_at(&text, from),
                        reference_find(&pattern, &text, from),
                        "{pattern:?} on {text:?} from {from}"
                    );
                }
            }
        }
    }
}
