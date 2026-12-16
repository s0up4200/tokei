use std::sync::OnceLock;

use aho_corasick::{AhoCorasick, AhoCorasickKind, MatchKind, StartKind};
use grep_searcher::LineStep;
use log::Level::Trace;

use super::embedding::{
    ENDING_MARKDOWN_REGEX, STARTING_MARKDOWN_REGEX, START_SCRIPT, START_STYLE, START_TEMPLATE,
};
use crate::LanguageType::LinguaFranca;
use crate::{stats::CodeStats, utils::ext::SliceExt, Config, LanguageType};

#[inline(always)]
pub(crate) fn fast_starts_with(haystack: &[u8], needle: &[u8]) -> bool {
    let n = needle.len();
    if haystack.len() < n {
        return false;
    }
    match n {
        0 => true,
        1 => haystack[0] == needle[0],
        2 => haystack[0] == needle[0] && haystack[1] == needle[1],
        3 => haystack[0] == needle[0] && haystack[1] == needle[1] && haystack[2] == needle[2],
        _ => haystack[0] == needle[0] && &haystack[1..n] == &needle[1..],
    }
}

#[inline(always)]
pub(crate) fn fast_ends_with(haystack: &[u8], needle: &[u8]) -> bool {
    let n = needle.len();
    let h = haystack.len();
    if h < n {
        return false;
    }
    match n {
        0 => true,
        1 => haystack[h - 1] == needle[0],
        2 => haystack[h - 2] == needle[0] && haystack[h - 1] == needle[1],
        3 => {
            haystack[h - 3] == needle[0]
                && haystack[h - 2] == needle[1]
                && haystack[h - 1] == needle[2]
        }
        _ => haystack[h - 1] == needle[n - 1] && &haystack[h - n..h - 1] == &needle[..n - 1],
    }
}

/// Inline small stack for multi-line comment nesting (zero heap allocations for depth <= 1).
#[derive(Clone, Debug, Default)]
pub(crate) struct CommentStack {
    top: Option<&'static str>,
    rest: Vec<&'static str>,
}

impl CommentStack {
    #[inline(always)]
    pub(crate) fn is_empty(&self) -> bool {
        self.top.is_none()
    }

    #[inline(always)]
    pub(crate) fn last(&self) -> Option<&'static str> {
        self.top
    }

    #[inline(always)]
    pub(crate) fn push(&mut self, val: &'static str) {
        if let Some(prev) = self.top.replace(val) {
            self.rest.push(prev);
        }
    }

    #[inline(always)]
    pub(crate) fn pop(&mut self) -> Option<&'static str> {
        let res = self.top.take();
        if !self.rest.is_empty() {
            self.top = self.rest.pop();
        }
        res
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PlainToken {
    ContextMarkdown,
    ContextRust(&'static [u8]),
    ContextLinguaFranca,
    ContextHtmlScript,
    ContextHtmlStyle,
    ContextHtmlTemplate,
    DocQuote(&'static str),
    VerbatimQuote(&'static str),
    Quote(&'static str),
    /// A `"` quote that may have folded prefix variants (e.g. `r##"`, `r#"`, `#"`, `@"`).
    DoubleQuoteWithPrefixes(&'static str),
    MultiLineComment(&'static str, bool),
    LineComment,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DoubleQuotePrefix {
    pub prefix: &'static [u8],
    pub end: &'static str,
    pub is_verbatim: bool,
    pub is_doc_quote: bool,
}

/// Tracks the syntax of the language as well as the current state in the file.
/// Current has what could be consider three types of mode.
/// - `plain` mode: This is the normal state, blanks are counted as blanks,
///   string literals can trigger `string` mode, and comments can trigger
///   `comment` mode.
/// - `string` mode: This when the state machine is current inside a string
///   literal for a given language, comments cannot trigger `comment` mode while
///   in `string` mode.
/// - `comment` mode: This when the state machine is current inside a comment
///   for a given language, strings cannot trigger `string` mode while in
///   `comment` mode.
#[derive(Clone, Debug)]
pub(crate) struct SyntaxCounter {
    pub(crate) shared: &'static SharedMatchers,
    pub(crate) quote: Option<&'static str>,
    pub(crate) quote_is_doc_quote: bool,
    pub(crate) stack: CommentStack,
    pub(crate) quote_is_verbatim: bool,
    pub(crate) lf_embedded_language: Option<LanguageType>,
}

#[derive(Clone, Debug)]
pub(crate) struct FileContext {
    pub(crate) language: LanguageContext,
    pub(crate) stats: CodeStats,
    pub(crate) end: usize,
}

impl FileContext {
    pub fn new(language: LanguageContext, end: usize, stats: CodeStats) -> Self {
        Self {
            language,
            stats,
            end,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum LanguageContext {
    Html {
        language: LanguageType,
    },
    LinguaFranca,
    Markdown {
        balanced: bool,
        language: LanguageType,
    },
    Rust,
}

#[derive(Debug)]
pub(crate) enum PlainSearcher {
    One(u8, Box<[(&'static [u8], PlainToken)]>),
    Two(
        u8,
        Box<[(&'static [u8], PlainToken)]>,
        u8,
        Box<[(&'static [u8], PlainToken)]>,
    ),
    Three(
        u8,
        Box<[(&'static [u8], PlainToken)]>,
        u8,
        Box<[(&'static [u8], PlainToken)]>,
        u8,
        Box<[(&'static [u8], PlainToken)]>,
    ),
    AhoCorasick(AhoCorasick, Box<[PlainToken]>),
}

impl PlainSearcher {
    #[inline]
    pub(crate) fn find(&self, haystack: &[u8]) -> Option<(usize, usize, PlainToken)> {
        match self {
            PlainSearcher::One(b0, pats0) => {
                let mut p = 0;
                while let Some(off) = memchr::memchr(*b0, &haystack[p..]) {
                    let pos = p + off;
                    let w = &haystack[pos..];
                    for &(pat, tok) in pats0.iter() {
                        if fast_starts_with(w, pat) {
                            return Some((pos, pos + pat.len(), tok));
                        }
                    }
                    p = pos + 1;
                }
                None
            }
            PlainSearcher::Two(b0, pats0, b1, pats1) => {
                let mut p = 0;
                while let Some(off) = memchr::memchr2(*b0, *b1, &haystack[p..]) {
                    let pos = p + off;
                    let w = &haystack[pos..];
                    let pats = if w[0] == *b0 { pats0 } else { pats1 };
                    for &(pat, tok) in pats.iter() {
                        if fast_starts_with(w, pat) {
                            return Some((pos, pos + pat.len(), tok));
                        }
                    }
                    p = pos + 1;
                }
                None
            }
            PlainSearcher::Three(b0, pats0, b1, pats1, b2, pats2) => {
                let mut p = 0;
                while let Some(off) = memchr::memchr3(*b0, *b1, *b2, &haystack[p..]) {
                    let pos = p + off;
                    let w = &haystack[pos..];
                    let pats = if w[0] == *b0 {
                        pats0
                    } else if w[0] == *b1 {
                        pats1
                    } else {
                        pats2
                    };
                    for &(pat, tok) in pats.iter() {
                        if fast_starts_with(w, pat) {
                            return Some((pos, pos + pat.len(), tok));
                        }
                    }
                    p = pos + 1;
                }
                None
            }
            PlainSearcher::AhoCorasick(ac, tokens) => {
                let m = ac.find(haystack)?;
                Some((m.start(), m.end(), tokens[m.pattern().as_usize()]))
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct SharedMatchers {
    pub allows_nested: bool,
    pub important_syntax: Option<AhoCorasick>,
    pub plain_searcher: Option<PlainSearcher>,
    pub double_quote_prefixes: Box<[DoubleQuotePrefix]>,
    /// Fast path when there is exactly 1 multi-line/nested comment pair (start, end).
    pub single_comment_pair: Option<(&'static [u8], &'static [u8], bool)>,
    /// General matcher for languages with >1 multi-line/nested comment pairs.
    pub comment_matcher: Option<AhoCorasick>,
    pub is_fortran: bool,
    pub is_literate: bool,
    pub line_comments: &'static [&'static str],
    pub any_multi_line_comments: &'static [(&'static str, &'static str)],
    pub multi_line_comments: &'static [(&'static str, &'static str)],
    pub nested_comments: &'static [(&'static str, &'static str)],
    pub string_literals: &'static [(&'static str, &'static str)],
}

static MATCHERS: [OnceLock<SharedMatchers>; LanguageType::COUNT] = {
    const INIT: OnceLock<SharedMatchers> = OnceLock::new();
    [INIT; LanguageType::COUNT]
};

impl SharedMatchers {
    #[inline]
    pub fn get(language: LanguageType) -> &'static Self {
        MATCHERS[language as usize].get_or_init(|| Self::init(language))
    }

    pub fn init(language: LanguageType) -> Self {
        fn build_ac(patterns: &[&'static str], kind: MatchKind) -> Option<AhoCorasick> {
            if patterns.is_empty() {
                return None;
            }
            Some(
                AhoCorasick::builder()
                    .match_kind(kind)
                    .start_kind(StartKind::Unanchored)
                    .prefilter(true)
                    .kind(Some(AhoCorasickKind::DFA))
                    .build(patterns)
                    .unwrap(),
            )
        }

        let doc_quotes = language.doc_quotes();
        let verbatim_string_literals = language.verbatim_quotes();
        let string_literals = language.quotes();
        let multi_line_comments = language.multi_line_comments();
        let nested_comments = language.nested_comments();
        let line_comments = language.line_comments();
        let any_multi_line_comments = language.any_multi_line_comments();
        let important_syntax_patterns = language.important_syntax();

        // Check if `"` is a plain string literal and if we can fold `...\"` prefix quotes
        // (like Rust's `r##"`, `r#"`, `#"`, C#'s `@"`, Swift's `#"`) into the `"` handler so
        // `plain_matcher` avoids false-positive prefilter stops on common letters like `'r'`.
        let has_plain_double_quote = string_literals.iter().any(|&(s, _)| s == "\"");
        let mut plain_patterns: Vec<&'static str> = Vec::new();
        let mut plain_tokens: Vec<PlainToken> = Vec::new();

        // Collect all non-quote first bytes so we only fold a prefix if none of its bytes
        // could start a higher-or-equal priority non-quote token.
        let mut non_quote_first_bytes = [false; 256];
        for &c in line_comments {
            if let Some(&b) = c.as_bytes().first() {
                non_quote_first_bytes[b as usize] = true;
            }
        }
        for &(s, _) in multi_line_comments.iter().chain(nested_comments.iter()) {
            if let Some(&b) = s.as_bytes().first() {
                non_quote_first_bytes[b as usize] = true;
            }
        }
        match language {
            LanguageType::Markdown | LanguageType::UnrealDeveloperMarkdown => {
                non_quote_first_bytes[b'`' as usize] = true;
            }
            LanguageType::Rust => {
                non_quote_first_bytes[b'/' as usize] = true;
            }
            LanguageType::LinguaFranca => {
                non_quote_first_bytes[b'{' as usize] = true;
            }
            LanguageType::Html
            | LanguageType::RubyHtml
            | LanguageType::Svelte
            | LanguageType::Vue
            | LanguageType::GlimmerJs
            | LanguageType::GlimmerTs => {
                non_quote_first_bytes[b'<' as usize] = true;
            }
            _ => {}
        }

        let can_fold_prefix = |s: &'static str| -> bool {
            if !has_plain_double_quote || s.len() <= 1 || !s.ends_with('"') {
                return false;
            }
            let prefix = &s.as_bytes()[..s.len() - 1];
            // Prefix must not contain `"` or any byte that starts another token.
            !prefix
                .iter()
                .any(|&b| b == b'"' || non_quote_first_bytes[b as usize])
        };

        // Also check that no other non-folded quote starts with a byte in the folded prefix
        // (simplest & safest: only fold if no other quote starts with any byte of the prefix).
        let mut double_quote_prefixes: Vec<DoubleQuotePrefix> = Vec::new();
        let mut folded_starts: Vec<&'static str> = Vec::new();

        // Candidate foldable quotes in exact precedence order: doc -> verbatim -> normal.
        // Only fold if all quote patterns that share a byte with the prefix are also folded.
        if has_plain_double_quote {
            let mut candidates: Vec<(&'static str, &'static str, bool, bool)> = Vec::new();
            for &(s, e) in doc_quotes {
                if can_fold_prefix(s) {
                    candidates.push((s, e, false, true));
                }
            }
            for &(s, e) in verbatim_string_literals {
                if can_fold_prefix(s) {
                    candidates.push((s, e, true, false));
                }
            }
            for &(s, e) in string_literals {
                if can_fold_prefix(s) {
                    candidates.push((s, e, false, false));
                }
            }
            // Verify none of the non-candidate quotes start with a byte used by a candidate prefix.
            let mut non_cand_quote_first = [false; 256];
            for &(s, _) in doc_quotes
                .iter()
                .chain(verbatim_string_literals.iter())
                .chain(string_literals.iter())
            {
                if s != "\"" && !candidates.iter().any(|&(cs, _, _, _)| cs == s) {
                    if let Some(&b) = s.as_bytes().first() {
                        non_cand_quote_first[b as usize] = true;
                    }
                }
            }
            for (s, end, is_verbatim, is_doc_quote) in candidates {
                let prefix = &s.as_bytes()[..s.len() - 1];
                if !prefix.iter().any(|&b| non_cand_quote_first[b as usize]) {
                    if !folded_starts.contains(&s) {
                        folded_starts.push(s);
                        double_quote_prefixes.push(DoubleQuotePrefix {
                            prefix,
                            end,
                            is_verbatim,
                            is_doc_quote,
                        });
                    }
                }
            }
        }

        let mut push_unique = |pat: &'static str, tok: PlainToken| {
            if !pat.is_empty() && !plain_patterns.contains(&pat) {
                plain_patterns.push(pat);
                plain_tokens.push(tok);
            }
        };

        // 1. Embedded contexts (highest precedence in plain mode)
        match language {
            LanguageType::Markdown | LanguageType::UnrealDeveloperMarkdown => {
                push_unique("```", PlainToken::ContextMarkdown);
            }
            LanguageType::Rust => {
                push_unique("///", PlainToken::ContextRust(b"///"));
                push_unique("//!", PlainToken::ContextRust(b"//!"));
            }
            LanguageType::LinguaFranca => {
                push_unique("{=", PlainToken::ContextLinguaFranca);
            }
            LanguageType::Html
            | LanguageType::RubyHtml
            | LanguageType::Svelte
            | LanguageType::Vue
            | LanguageType::GlimmerJs
            | LanguageType::GlimmerTs => {
                if important_syntax_patterns.contains(&"<script") {
                    push_unique("<script", PlainToken::ContextHtmlScript);
                }
                if important_syntax_patterns.contains(&"<style") {
                    push_unique("<style", PlainToken::ContextHtmlStyle);
                }
                if important_syntax_patterns.contains(&"<template") {
                    push_unique("<template", PlainToken::ContextHtmlTemplate);
                }
            }
            _ => {}
        }

        // 2. Doc quotes
        for &(start, end) in doc_quotes {
            if !folded_starts.contains(&start) {
                push_unique(start, PlainToken::DocQuote(end));
            }
        }
        // 3. Verbatim quotes
        for &(start, end) in verbatim_string_literals {
            if !folded_starts.contains(&start) {
                push_unique(start, PlainToken::VerbatimQuote(end));
            }
        }
        // 4. Normal string literals
        for &(start, end) in string_literals {
            if folded_starts.contains(&start) {
                continue;
            }
            if start == "\"" && !double_quote_prefixes.is_empty() {
                push_unique(start, PlainToken::DoubleQuoteWithPrefixes(end));
            } else {
                push_unique(start, PlainToken::Quote(end));
            }
        }
        // 5. Multi-line & nested comments
        for &(start, end) in multi_line_comments {
            push_unique(start, PlainToken::MultiLineComment(end, false));
        }
        for &(start, end) in nested_comments {
            push_unique(start, PlainToken::MultiLineComment(end, true));
        }
        // 6. Line comments
        for &c in line_comments {
            push_unique(c, PlainToken::LineComment);
        }

        let total_ml = multi_line_comments.len() + nested_comments.len();
        let (single_comment_pair, comment_matcher) = if total_ml == 1 {
            let (s, e, is_nested) = if let Some(&(s, e)) = multi_line_comments.first() {
                (s.as_bytes(), e.as_bytes(), false)
            } else {
                let (s, e) = nested_comments[0];
                (s.as_bytes(), e.as_bytes(), true)
            };
            (Some((s, e, is_nested)), None)
        } else if total_ml > 1 {
            let mut cm_pats: Vec<&'static str> = Vec::with_capacity(total_ml * 2);
            for &(_, e) in multi_line_comments.iter().chain(nested_comments.iter()) {
                if !e.is_empty() && !cm_pats.contains(&e) {
                    cm_pats.push(e);
                }
            }
            for &(s, _) in multi_line_comments.iter().chain(nested_comments.iter()) {
                if !s.is_empty() && !cm_pats.contains(&s) {
                    cm_pats.push(s);
                }
            }
            (None, build_ac(&cm_pats, MatchKind::LeftmostFirst))
        } else {
            (None, None)
        };

        let plain_searcher = if plain_patterns.is_empty() {
            None
        } else {
            let mut groups: Vec<(u8, Vec<(&'static [u8], PlainToken)>)> = Vec::new();
            for (&pat, &tok) in plain_patterns.iter().zip(plain_tokens.iter()) {
                let bytes = pat.as_bytes();
                let b0 = bytes[0];
                if let Some((_, list)) = groups.iter_mut().find(|(b, _)| *b == b0) {
                    list.push((bytes, tok));
                } else {
                    groups.push((b0, vec![(bytes, tok)]));
                }
            }
            match groups.len() {
                1 => {
                    let (b0, p0) = groups.pop().unwrap();
                    Some(PlainSearcher::One(b0, p0.into_boxed_slice()))
                }
                2 => {
                    let (b1, p1) = groups.pop().unwrap();
                    let (b0, p0) = groups.pop().unwrap();
                    Some(PlainSearcher::Two(
                        b0,
                        p0.into_boxed_slice(),
                        b1,
                        p1.into_boxed_slice(),
                    ))
                }
                3 => {
                    let (b2, p2) = groups.pop().unwrap();
                    let (b1, p1) = groups.pop().unwrap();
                    let (b0, p0) = groups.pop().unwrap();
                    Some(PlainSearcher::Three(
                        b0,
                        p0.into_boxed_slice(),
                        b1,
                        p1.into_boxed_slice(),
                        b2,
                        p2.into_boxed_slice(),
                    ))
                }
                _ => build_ac(&plain_patterns, MatchKind::LeftmostFirst)
                    .map(|ac| PlainSearcher::AhoCorasick(ac, plain_tokens.into_boxed_slice())),
            }
        };

        Self {
            allows_nested: language.allows_nested(),
            is_fortran: language.is_fortran(),
            is_literate: language.is_literate(),
            important_syntax: build_ac(important_syntax_patterns, MatchKind::LeftmostLongest),
            plain_searcher,
            double_quote_prefixes: double_quote_prefixes.into_boxed_slice(),
            single_comment_pair,
            comment_matcher,
            line_comments,
            multi_line_comments,
            any_multi_line_comments,
            nested_comments,
            string_literals,
        }
    }
}

#[derive(Debug)]
pub(crate) enum AnalysisReport {
    /// No child languages were found.
    Normal,
    ChildLanguage(FileContext),
}

enum ContextMatch {
    Found(FileContext),
    RetryAt(usize),
    Exhausted,
}

impl SyntaxCounter {
    #[inline]
    pub(crate) fn new(language: LanguageType) -> Self {
        Self {
            shared: SharedMatchers::get(language),
            quote_is_doc_quote: false,
            quote_is_verbatim: false,
            stack: CommentStack::default(),
            lf_embedded_language: None,
            quote: None,
        }
    }

    /// Returns whether the syntax is currently in plain mode.
    #[inline(always)]
    pub(crate) fn is_plain_mode(&self) -> bool {
        self.quote.is_none() && self.stack.is_empty()
    }

    pub(crate) fn get_lf_target_language(&self) -> LanguageType {
        // in case the target declaration was not found, default it to that language
        const DEFAULT_LANG: LanguageType = LinguaFranca;
        self.lf_embedded_language.unwrap_or(DEFAULT_LANG)
    }

    /// Fast scanner for a single line `lines[start..end]`, using precompiled SIMD/DFA matchers
    /// instead of byte-by-byte scanning.
    #[inline]
    pub(crate) fn perform_multi_line_analysis(
        &mut self,
        lines: &[u8],
        start: usize,
        end: usize,
        config: &Config,
    ) -> AnalysisReport {
        self.perform_multi_line_analysis_with_initial(lines, start, end, config, None)
    }

    /// Same as `perform_multi_line_analysis`, optionally starting with an already-found
    /// plain-mode match `(abs_start, abs_end, token)` to avoid rescanning the prefix of the line.
    pub(crate) fn perform_multi_line_analysis_with_initial(
        &mut self,
        lines: &[u8],
        start: usize,
        end: usize,
        config: &Config,
        mut initial_plain_match: Option<(usize, usize, PlainToken)>,
    ) -> AnalysisReport {
        let mut pos = start;
        let mut scan_start = start;
        let mut md_exhausted = false;
        let mut script_exhausted = false;
        let mut style_exhausted = false;
        let mut template_exhausted = false;

        while pos < end {
            // 1. String mode: jump directly to closing quote or escape backslash.
            if let Some(end_quote) = self.quote {
                let q = end_quote.as_bytes();
                let q0 = q[0];
                let slice = &lines[pos..end];
                let rel = if self.quote_is_verbatim {
                    memchr::memchr(q0, slice)
                } else {
                    memchr::memchr2(q0, b'\\', slice)
                };
                let Some(off) = rel else {
                    break;
                };
                pos += off;
                let window = &lines[pos..];
                if fast_starts_with(window, q) {
                    self.quote = None;
                    trace!("End {:?}", end_quote);
                    pos += q.len();
                    scan_start = pos;
                    continue;
                }
                if !self.quote_is_verbatim && lines[pos] == b'\\' {
                    if window.len() >= 2 && window[1] == b'\\' {
                        pos += 2;
                        continue;
                    }
                    if window.len() >= 2
                        && self
                            .shared
                            .string_literals
                            .iter()
                            .any(|(s, _)| fast_starts_with(&window[1..], s.as_bytes()))
                    {
                        pos += 2;
                        continue;
                    }
                }
                pos += 1;
                continue;
            }

            // 2. Multi-line comment mode: jump directly to closing or nested opening delimiter.
            if let Some(end_comment) = self.stack.last() {
                if let Some((open, close, is_nested)) = self.shared.single_comment_pair {
                    let slice = &lines[pos..end];
                    let rel = if open[0] == close[0] {
                        memchr::memchr(close[0], slice)
                    } else {
                        memchr::memchr2(close[0], open[0], slice)
                    };
                    let Some(off) = rel else {
                        break;
                    };
                    pos += off;
                    let window = &lines[pos..];
                    if fast_starts_with(window, close) {
                        self.stack.pop();
                        if log_enabled!(Trace) {
                            if self.stack.is_empty() {
                                trace!("End {:?}", end_comment);
                            } else {
                                trace!("End {:?}. Still in comments.", end_comment);
                            }
                        }
                        pos += close.len();
                        scan_start = pos;
                    } else if fast_starts_with(window, open) {
                        if self.shared.allows_nested || is_nested {
                            self.stack.push(end_comment);
                        }
                        pos += open.len();
                    } else {
                        pos += 1;
                    }
                    continue;
                } else if let Some(ref cm) = self.shared.comment_matcher {
                    let Some(m) = cm.find(&lines[pos..end]) else {
                        break;
                    };
                    pos += m.start();
                    let window = &lines[pos..];
                    let ec = end_comment.as_bytes();
                    if fast_starts_with(window, ec) {
                        self.stack.pop();
                        pos += ec.len();
                        scan_start = pos;
                    } else if let Some(skip) = self.parse_multi_line_comment(window) {
                        pos += skip;
                    } else {
                        pos += 1;
                    }
                    continue;
                } else {
                    break;
                }
            }

            // 3. Plain mode: jump directly to next quote, comment, or embedded context token.
            let (m_start, m_end, token) = if let Some(init) = initial_plain_match.take() {
                init
            } else {
                let Some(ref ps) = self.shared.plain_searcher else {
                    break;
                };
                let Some((rel_start, rel_end, tok)) = ps.find(&lines[pos..end]) else {
                    break;
                };
                (pos + rel_start, pos + rel_end, tok)
            };

            match token {
                PlainToken::LineComment => {
                    trace!("Start line comment");
                    break;
                }
                PlainToken::DocQuote(end_q) => {
                    trace!("Start Doc");
                    self.quote = Some(end_q);
                    self.quote_is_verbatim = false;
                    self.quote_is_doc_quote = true;
                    pos = m_end;
                }
                PlainToken::VerbatimQuote(end_q) => {
                    trace!("Start verbatim");
                    self.quote = Some(end_q);
                    self.quote_is_verbatim = true;
                    self.quote_is_doc_quote = false;
                    pos = m_end;
                }
                PlainToken::Quote(end_q) => {
                    trace!("Start quote");
                    self.quote = Some(end_q);
                    self.quote_is_verbatim = false;
                    self.quote_is_doc_quote = false;
                    pos = m_end;
                }
                PlainToken::DoubleQuoteWithPrefixes(default_end) => {
                    let prefix_slice = &lines[scan_start..m_start];
                    let mut matched_prefix = None;
                    for p in self.shared.double_quote_prefixes.iter() {
                        if fast_ends_with(prefix_slice, p.prefix) {
                            matched_prefix = Some(p);
                            break;
                        }
                    }
                    if let Some(p) = matched_prefix {
                        self.quote = Some(p.end);
                        self.quote_is_verbatim = p.is_verbatim;
                        self.quote_is_doc_quote = p.is_doc_quote;
                    } else {
                        self.quote = Some(default_end);
                        self.quote_is_verbatim = false;
                        self.quote_is_doc_quote = false;
                    }
                    pos = m_end;
                }
                PlainToken::MultiLineComment(end_c, _is_nested) => {
                    self.stack.push(end_c);
                    pos = m_end;
                }
                PlainToken::ContextRust(comment_syntax) => {
                    let ctx = self.parse_rust_context(lines, m_start, comment_syntax, config);
                    return AnalysisReport::ChildLanguage(ctx);
                }
                PlainToken::ContextMarkdown => {
                    if !md_exhausted {
                        match self.parse_markdown_context(lines, m_start, end, config) {
                            ContextMatch::Found(ctx) => return AnalysisReport::ChildLanguage(ctx),
                            ContextMatch::RetryAt(next) => {
                                pos = next;
                                continue;
                            }
                            ContextMatch::Exhausted => {
                                md_exhausted = true;
                            }
                        }
                    }
                    pos = m_end;
                }
                PlainToken::ContextLinguaFranca => {
                    let ctx = self.parse_lf_context(lines, m_end, config);
                    return AnalysisReport::ChildLanguage(ctx);
                }
                PlainToken::ContextHtmlScript => {
                    if !script_exhausted {
                        match self.parse_html_script_context(lines, m_start, end, config) {
                            ContextMatch::Found(ctx) => return AnalysisReport::ChildLanguage(ctx),
                            ContextMatch::RetryAt(next) => {
                                pos = next;
                                continue;
                            }
                            ContextMatch::Exhausted => {
                                script_exhausted = true;
                            }
                        }
                    }
                    pos = m_end;
                }
                PlainToken::ContextHtmlStyle => {
                    if !style_exhausted {
                        match self.parse_html_style_context(lines, m_start, end, config) {
                            ContextMatch::Found(ctx) => return AnalysisReport::ChildLanguage(ctx),
                            ContextMatch::RetryAt(next) => {
                                pos = next;
                                continue;
                            }
                            ContextMatch::Exhausted => {
                                style_exhausted = true;
                            }
                        }
                    }
                    pos = m_end;
                }
                PlainToken::ContextHtmlTemplate => {
                    if !template_exhausted {
                        match self.parse_html_template_context(lines, m_start, end, config) {
                            ContextMatch::Found(ctx) => return AnalysisReport::ChildLanguage(ctx),
                            ContextMatch::RetryAt(next) => {
                                pos = next;
                                continue;
                            }
                            ContextMatch::Exhausted => {
                                template_exhausted = true;
                            }
                        }
                    }
                    pos = m_end;
                }
            }
        }

        AnalysisReport::Normal
    }

    fn parse_rust_context(
        &self,
        lines: &[u8],
        start: usize,
        comment_syntax: &'static [u8],
        config: &Config,
    ) -> FileContext {
        let mut stepper = LineStep::new(b'\n', start, lines.len());
        let mut end_of_block = lines.len();
        let mut has_fence = false;
        let mut non_blanks = 0usize;
        let mut inner_blanks = 0usize;
        let mut trailing_blanks = 0usize;

        while let Some((s, e)) = stepper.next(lines) {
            let line = lines[s..e].trim_start();
            if fast_starts_with(line, comment_syntax) {
                trace!("{}", String::from_utf8_lossy(&lines[s..e]));
                let stripped = &line[3.min(line.len())..];
                if !has_fence && memchr::memmem::find(stripped, b"```").is_some() {
                    has_fence = true;
                }
                if stripped.trim().is_empty() {
                    if non_blanks > 0 {
                        trailing_blanks += 1;
                    }
                } else {
                    inner_blanks += trailing_blanks;
                    trailing_blanks = 0;
                    non_blanks += 1;
                }
                end_of_block = e;
            } else {
                end_of_block = s;
                break;
            }
        }

        let doc_block = if !has_fence {
            let mut stats = CodeStats::new();
            stats.comments = non_blanks;
            stats.blanks = inner_blanks;
            stats
        } else {
            let mut stepper = LineStep::new(b'\n', start, end_of_block);
            let mut markdown = Vec::with_capacity(end_of_block - start);
            while let Some((s, e)) = stepper.next(lines) {
                let line = lines[s..e].trim_start();
                let stripped = &line[3.min(line.len())..];
                markdown.extend_from_slice(stripped);
            }
            trace!("Markdown found: {:?}", String::from_utf8_lossy(&markdown));
            LanguageType::Markdown.parse_from_slice(markdown.trim(), config)
        };

        FileContext::new(LanguageContext::Rust, end_of_block, doc_block)
    }

    fn parse_markdown_context(
        &self,
        lines: &[u8],
        start: usize,
        end: usize,
        config: &Config,
    ) -> ContextMatch {
        use std::str::FromStr;

        let Some(opening_fence) = STARTING_MARKDOWN_REGEX.find(&lines[start..end]) else {
            return ContextMatch::Exhausted;
        };
        if opening_fence.start() != 0 {
            return ContextMatch::RetryAt(start + opening_fence.start());
        }
        let start_of_code = start + opening_fence.end();
        let closing_fence = ENDING_MARKDOWN_REGEX.find(&lines[start_of_code..]);
        if let Some(m) = &closing_fence {
            trace!("{:?}", String::from_utf8_lossy(m.as_bytes()));
        }
        let end_of_code =
            closing_fence.map_or_else(|| lines.len(), |fence| start_of_code + fence.start());
        let end_of_code_block =
            closing_fence.map_or_else(|| lines.len(), |fence| start_of_code + fence.end());
        let balanced = closing_fence.is_some();
        let identifier = &opening_fence.as_bytes().trim()[3..];

        let Some(language) = identifier
            .split(|&b| b == b',')
            .find_map(|s| LanguageType::from_str(&String::from_utf8_lossy(s)).ok())
        else {
            return ContextMatch::RetryAt(start_of_code);
        };
        trace!(
            "{} BLOCK: {:?}",
            language,
            String::from_utf8_lossy(&lines[start_of_code..end_of_code])
        );
        let stats = language.parse_from_slice(lines[start_of_code..end_of_code].trim(), config);

        ContextMatch::Found(FileContext::new(
            LanguageContext::Markdown { balanced, language },
            end_of_code_block,
            stats,
        ))
    }

    fn parse_lf_context(&self, lines: &[u8], start_of_code: usize, config: &Config) -> FileContext {
        let closing_fence = memchr::memmem::find(&lines[start_of_code..], b"=}");
        let end_of_code = closing_fence.map_or_else(|| lines.len(), |pos| start_of_code + pos);

        let block_contents = &lines[start_of_code..end_of_code];
        trace!("LF block: {:?}", String::from_utf8_lossy(block_contents));
        let stats = self.get_lf_target_language().parse_from_slice(
            block_contents.trim_first_and_last_line_of_whitespace(),
            config,
        );
        trace!("-> stats: {:?}", stats);

        FileContext::new(LanguageContext::LinguaFranca, end_of_code, stats)
    }

    fn parse_html_script_context(
        &self,
        lines: &[u8],
        start: usize,
        end: usize,
        config: &Config,
    ) -> ContextMatch {
        let Some(captures) = START_SCRIPT.captures(&lines[start..end]) else {
            return ContextMatch::Exhausted;
        };
        let Some(full) = captures.get(0) else {
            return ContextMatch::Exhausted;
        };
        if full.start() != 0 {
            return ContextMatch::RetryAt(start + 1);
        }
        let start_of_code = start + full.end();
        let Some(closing_pos) = memchr::memmem::find(&lines[start_of_code..], b"</script>") else {
            return ContextMatch::Exhausted;
        };
        let end_of_code = start_of_code + closing_pos;
        let language = captures
            .get(1)
            .and_then(|m| LanguageType::from_mime(&String::from_utf8_lossy(m.as_bytes().trim())))
            .unwrap_or(LanguageType::JavaScript);
        let script_contents = &lines[start_of_code..end_of_code];
        if script_contents.trim().is_empty() {
            return ContextMatch::RetryAt(start + 1);
        }
        let stats = language.parse_from_slice(
            script_contents.trim_first_and_last_line_of_whitespace(),
            config,
        );
        ContextMatch::Found(FileContext::new(
            LanguageContext::Html { language },
            end_of_code,
            stats,
        ))
    }

    fn parse_html_style_context(
        &self,
        lines: &[u8],
        start: usize,
        end: usize,
        config: &Config,
    ) -> ContextMatch {
        use std::str::FromStr;

        let Some(captures) = START_STYLE.captures(&lines[start..end]) else {
            return ContextMatch::Exhausted;
        };
        let Some(full) = captures.get(0) else {
            return ContextMatch::Exhausted;
        };
        if full.start() != 0 {
            return ContextMatch::RetryAt(start + 1);
        }
        let start_of_code = start + full.end();
        let Some(closing_pos) = memchr::memmem::find(&lines[start_of_code..], b"</style>") else {
            return ContextMatch::Exhausted;
        };
        let end_of_code = start_of_code + closing_pos;
        let language = captures
            .get(1)
            .and_then(|m| {
                LanguageType::from_str(&String::from_utf8_lossy(m.as_bytes().trim()).to_lowercase())
                    .ok()
            })
            .unwrap_or(LanguageType::Css);
        let style_contents = &lines[start_of_code..end_of_code];
        if style_contents.trim().is_empty() {
            return ContextMatch::RetryAt(start + 1);
        }
        let stats = language.parse_from_slice(
            style_contents.trim_first_and_last_line_of_whitespace(),
            config,
        );
        ContextMatch::Found(FileContext::new(
            LanguageContext::Html { language },
            end_of_code,
            stats,
        ))
    }

    fn parse_html_template_context(
        &self,
        lines: &[u8],
        start: usize,
        end: usize,
        config: &Config,
    ) -> ContextMatch {
        use std::str::FromStr;

        let Some(captures) = START_TEMPLATE.captures(&lines[start..end]) else {
            return ContextMatch::Exhausted;
        };
        let Some(full) = captures.get(0) else {
            return ContextMatch::Exhausted;
        };
        if full.start() != 0 {
            return ContextMatch::RetryAt(start + 1);
        }
        let start_of_code = start + full.end();
        let Some(closing_pos) = memchr::memmem::find(&lines[start_of_code..], b"</template>")
        else {
            return ContextMatch::Exhausted;
        };
        let end_of_code = start_of_code + closing_pos;
        let language = captures
            .get(1)
            .and_then(|m| {
                LanguageType::from_str(&String::from_utf8_lossy(m.as_bytes().trim()).to_lowercase())
                    .ok()
            })
            .unwrap_or(LanguageType::Html);
        let template_contents = &lines[start_of_code..end_of_code];
        if template_contents.trim().is_empty() {
            return ContextMatch::RetryAt(start + 1);
        }
        let stats = language.parse_from_slice(
            template_contents.trim_first_and_last_line_of_whitespace(),
            config,
        );
        ContextMatch::Found(FileContext::new(
            LanguageContext::Html { language },
            end_of_code,
            stats,
        ))
    }

    /// Performs a set of heuristics to determine whether a line is a comment or
    /// not. The procedure is as follows.
    ///
    /// - Yes/No: Counted as Comment
    ///
    /// 1. Check if we're in string mode
    ///  1. Check if string literal is a doc string and whether tokei has
    ///     been configured to treat them as comments.
    ///     - Yes: When the line starts with the doc string or when we are
    ///            continuing from a previous line.
    ///  - No: The string is a normal string literal or tokei isn't
    ///        configured to count them as comments.
    /// 2. If we're not in string mode, check if we left it this on this line.
    ///    - Yes: When we found a doc quote and we started in comments.
    /// 3. Yes: When the whole line is a comment e.g. `/* hello */`
    /// 4. Yes: When the previous line started a multi-line comment.
    /// 5. Yes: When the line starts with a comment.
    /// 6. No: Any other input.
    #[inline]
    pub(crate) fn line_is_comment(
        &self,
        trimmed: &[u8],
        config: &crate::Config,
        started_in_comments: bool,
    ) -> bool {
        if self.quote.is_some() {
            return self.quote_is_doc_quote && config.treat_doc_strings_as_comments == Some(true);
        }

        if started_in_comments {
            return true;
        }

        if self
            .shared
            .line_comments
            .iter()
            .any(|c| fast_starts_with(trimmed, c.as_bytes()))
        {
            return true;
        }

        if self
            .shared
            .any_multi_line_comments
            .iter()
            .any(|(start, end)| {
                fast_starts_with(trimmed, start.as_bytes())
                    && fast_ends_with(trimmed, end.as_bytes())
            })
        {
            return true;
        }

        if let Some(quote) = self.stack.last() {
            return self
                .shared
                .any_multi_line_comments
                .iter()
                .any(|(start, end)| *end == quote && fast_starts_with(trimmed, start.as_bytes()));
        }

        false
    }

    #[inline]
    pub(crate) fn parse_multi_line_comment(&mut self, window: &[u8]) -> Option<usize> {
        if self.quote.is_some() {
            return None;
        }

        let iter = self
            .shared
            .multi_line_comments
            .iter()
            .chain(self.shared.nested_comments);
        for &(start, end) in iter {
            if fast_starts_with(window, start.as_bytes()) {
                if self.stack.is_empty()
                    || self.shared.allows_nested
                    || self.shared.nested_comments.contains(&(start, end))
                {
                    self.stack.push(end);

                    if log_enabled!(Trace) && self.shared.allows_nested {
                        trace!("Start nested {:?}", start);
                    } else {
                        trace!("Start {:?}", start);
                    }
                }

                return Some(start.len());
            }
        }

        None
    }
}
