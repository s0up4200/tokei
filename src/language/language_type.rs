use std::{
    borrow::Cow,
    fmt,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    str::FromStr,
};

use crate::{
    config::Config,
    language::syntax::{
        fast_starts_with, AnalysisReport, FileContext, LanguageContext, PlainToken, SyntaxCounter,
    },
    stats::{CodeStats, Report},
    utils::{ext::SliceExt, fs as fsutils},
};

use encoding_rs_io::DecodeReaderBytesBuilder;
use once_cell::sync::Lazy;
use rayon::prelude::*;
use serde::Serialize;

use self::LanguageType::*;

include!(concat!(env!("OUT_DIR"), "/language_type.rs"));

impl Serialize for LanguageType {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.name())
    }
}

impl LanguageType {
    /// Parses a given [`Path`] using the [`LanguageType`]. Returning [`Report`]
    /// on success and giving back ownership of [`PathBuf`] on error.
    pub fn parse(self, path: PathBuf, config: &Config) -> Result<Report, (io::Error, PathBuf)> {
        let mut buf = Vec::new();
        self.parse_with_buf(path, config, &mut buf)
    }

    pub(crate) fn parse_with_buf(
        self,
        path: PathBuf,
        config: &Config,
        buf: &mut Vec<u8>,
    ) -> Result<Report, (io::Error, PathBuf)> {
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) => return Err((e, path)),
        };

        buf.clear();
        if let Err(e) = f.read_to_end(buf) {
            return Err((e, path));
        }

        let mut stats = Report::new(path);

        if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
            if std::str::from_utf8(&buf[3..]).is_ok() {
                stats += self.parse_from_slice(&buf[3..], config);
            } else {
                let mut decoded = Vec::with_capacity(buf.len());
                let mut reader = DecodeReaderBytesBuilder::new().build(&buf[..]);
                if let Err(e) = reader.read_to_end(&mut decoded) {
                    return Err((e, stats.name));
                }
                stats += self.parse_from_slice(&decoded, config);
            }
        } else if buf.starts_with(&[0xFF, 0xFE]) || buf.starts_with(&[0xFE, 0xFF]) {
            let mut decoded = Vec::with_capacity(buf.len());
            let mut reader = DecodeReaderBytesBuilder::new().build(&buf[..]);
            if let Err(e) = reader.read_to_end(&mut decoded) {
                return Err((e, stats.name));
            }
            stats += self.parse_from_slice(&decoded, config);
        } else {
            stats += self.parse_from_slice(&buf[..], config);
        }

        if buf.capacity() > 4 * 1024 * 1024 {
            *buf = Vec::with_capacity(64 * 1024);
        }

        Ok(stats)
    }

    /// Parses the text provided as the given [`LanguageType`].
    pub fn parse_from_str<A: AsRef<str>>(self, text: A, config: &Config) -> CodeStats {
        self.parse_from_slice(text.as_ref().as_bytes(), config)
    }

    /// Parses the bytes provided as the given [`LanguageType`].
    pub fn parse_from_slice<A: AsRef<[u8]>>(self, text: A, config: &Config) -> CodeStats {
        let text = text.as_ref();

        if self == Jupyter {
            return self
                .parse_jupyter(text.as_ref(), config)
                .unwrap_or_default();
        }

        let syntax = {
            let mut syntax_mut = SyntaxCounter::new(self);
            if self == LinguaFranca {
                syntax_mut.lf_embedded_language = self.find_lf_target_language(text);
            }
            syntax_mut
        };

        let is_fortran = syntax.shared.is_fortran;
        let is_literate = syntax.shared.is_literate;
        let comments = syntax.shared.line_comments;

        let Some(ref important) = syntax.shared.important_syntax else {
            let (blanks, code, comment_lines) =
                count_simple_lines(text, is_fortran, is_literate, comments);
            let mut stats = CodeStats::new();
            stats.blanks = blanks;
            stats.code = code;
            stats.comments = comment_lines;
            return stats;
        };

        match important.find(text) {
            None => {
                let (blanks, code, comment_lines) =
                    count_simple_lines(text, is_fortran, is_literate, comments);
                let mut stats = CodeStats::new();
                stats.blanks = blanks;
                stats.code = code;
                stats.comments = comment_lines;
                stats
            }
            Some(m) => {
                if let Some(nl_pos) = memchr::memrchr(b'\n', &text[..m.start()]) {
                    let (skippable_text, rest) = text.split_at(nl_pos + 1);
                    trace!(
                        "Using Simple Parse on {:?}",
                        String::from_utf8_lossy(skippable_text)
                    );
                    let (blanks, code, comment_lines) =
                        count_simple_lines(skippable_text, is_fortran, is_literate, comments);
                    let mut stats = CodeStats::new();
                    stats.blanks = blanks;
                    stats.code = code;
                    stats.comments = comment_lines;
                    self.parse_lines(config, rest, stats, syntax)
                } else {
                    self.parse_lines(config, text, CodeStats::new(), syntax)
                }
            }
        }
    }

    #[inline]
    fn parse_lines(
        self,
        config: &Config,
        lines: &[u8],
        mut stats: CodeStats,
        mut syntax: SyntaxCounter,
    ) -> CodeStats {
        let mut pos = 0;
        let len = lines.len();

        while pos < len {
            let start = pos;
            let end = match memchr::memchr(b'\n', &lines[pos..]) {
                Some(off) => pos + off + 1,
                None => len,
            };
            pos = end;

            let raw_line = &lines[start..end];
            let (trim_start_rel, trim_end_rel) = raw_line.trim_bounds();
            let is_blank = trim_start_rel == trim_end_rel;

            if syntax.is_plain_mode() {
                if is_blank {
                    stats.blanks += 1;
                    trace!("Blank No.{}", stats.blanks);
                    continue;
                }

                if syntax.shared.is_fortran {
                    if syntax
                        .shared
                        .important_syntax
                        .as_ref()
                        .map_or(true, |ac| !ac.is_match(raw_line))
                    {
                        if syntax.shared.is_literate
                            || syntax
                                .shared
                                .line_comments
                                .iter()
                                .any(|c| fast_starts_with(raw_line, c.as_bytes()))
                        {
                            stats.comments += 1;
                            trace!("Comment No.{}", stats.comments);
                        } else {
                            stats.code += 1;
                            trace!("Code No.{}", stats.code);
                        }
                        continue;
                    }
                } else {
                    let trim_start = start + trim_start_rel;
                    let trim_end = start + trim_end_rel;
                    let trimmed = &lines[trim_start..trim_end];
                    trace!("{}", String::from_utf8_lossy(trimmed));

                    let Some(ref ps) = syntax.shared.plain_searcher else {
                        if syntax.shared.is_literate {
                            stats.comments += 1;
                        } else {
                            stats.code += 1;
                        }
                        continue;
                    };

                    match ps.find(&lines[trim_start..end]) {
                        None => {
                            trace!("^ Skippable");
                            if syntax.shared.is_literate {
                                stats.comments += 1;
                                trace!("Comment No.{}", stats.comments);
                            } else {
                                stats.code += 1;
                                trace!("Code No.{}", stats.code);
                            }
                            continue;
                        }
                        Some((rel_start, rel_end, tok)) => {
                            if matches!(tok, PlainToken::LineComment) {
                                if syntax.shared.is_literate
                                    || (rel_start == 0 && rel_end <= trimmed.len())
                                {
                                    stats.comments += 1;
                                    trace!("Comment No.{}", stats.comments);
                                } else {
                                    stats.code += 1;
                                    trace!("Code No.{}", stats.code);
                                }
                                continue;
                            }

                            let init = Some((trim_start + rel_start, trim_start + rel_end, tok));
                            match syntax.perform_multi_line_analysis_with_initial(
                                lines, trim_start, end, config, init,
                            ) {
                                AnalysisReport::Normal => {}
                                AnalysisReport::ChildLanguage(FileContext {
                                    language,
                                    end: ctx_end,
                                    stats: blob,
                                }) => {
                                    apply_child_context(&mut stats, &syntax, language, blob);
                                    pos = ctx_end;
                                    continue;
                                }
                            }

                            let is_comment = if syntax.shared.is_literate {
                                true
                            } else if rel_start > 0 && syntax.quote.is_none() {
                                false
                            } else {
                                syntax.line_is_comment(trimmed, config, false)
                            };

                            if is_comment {
                                stats.comments += 1;
                                trace!("Comment No.{}", stats.comments);
                            } else {
                                stats.code += 1;
                                trace!("Code No.{}", stats.code);
                            }
                            continue;
                        }
                    }
                }
            }

            let trimmed = &lines[start + trim_start_rel..start + trim_end_rel];
            trace!("{}", String::from_utf8_lossy(trimmed));

            let started_in_comments = !syntax.stack.is_empty()
                || (config.treat_doc_strings_as_comments == Some(true)
                    && syntax.quote.is_some()
                    && syntax.quote_is_doc_quote);

            match syntax.perform_multi_line_analysis(lines, start, end, config) {
                AnalysisReport::Normal => {}
                AnalysisReport::ChildLanguage(FileContext {
                    language,
                    end: ctx_end,
                    stats: blob,
                }) => {
                    apply_child_context(&mut stats, &syntax, language, blob);
                    pos = ctx_end;
                    continue;
                }
            }

            if syntax.shared.is_literate
                || syntax.line_is_comment(trimmed, config, started_in_comments)
            {
                stats.comments += 1;
                trace!("Comment No.{}", stats.comments);
                trace!("Was the Comment stack empty?: {}", !started_in_comments);
            } else {
                stats.code += 1;
                trace!("Code No.{}", stats.code);
            }
        }

        stats
    }

    fn parse_jupyter(&self, json: &[u8], config: &Config) -> Option<CodeStats> {
        #[derive(Deserialize)]
        struct Jupyter {
            cells: Vec<JupyterCell>,
            metadata: JupyterMetadata,
        }

        #[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
        #[serde(rename_all = "lowercase")]
        enum CellType {
            Markdown,
            Code,
        }

        #[derive(Deserialize)]
        struct JupyterCell {
            cell_type: CellType,
            source: Vec<String>,
        }

        #[derive(Deserialize)]
        struct JupyterMetadata {
            kernelspec: serde_json::Value,
            language_info: serde_json::Value,
        }

        let jupyter: Jupyter = serde_json::from_slice(json).ok()?;

        let mut jupyter_stats = CodeStats::new();

        let language = jupyter
            .metadata
            .kernelspec
            .get("language")
            .and_then(serde_json::Value::as_str)
            .and_then(|v| LanguageType::from_str(v).ok())
            .or_else(|| {
                jupyter
                    .metadata
                    .language_info
                    .get("file_extension")
                    .and_then(serde_json::Value::as_str)
                    .and_then(LanguageType::from_file_extension)
            })
            .unwrap_or(LanguageType::Python);

        let iter = jupyter
            .cells
            .par_iter()
            .map(|cell| match cell.cell_type {
                CellType::Markdown => (
                    LanguageType::Markdown,
                    LanguageType::Markdown.parse_from_str(cell.source.join(""), config),
                ),
                CellType::Code => (
                    language,
                    language.parse_from_str(cell.source.join(""), config),
                ),
            })
            .collect::<Vec<_>>();

        for (language, stats) in iter {
            *jupyter_stats.blobs.entry(language).or_default() += &stats;
            jupyter_stats += &stats;
        }

        Some(jupyter_stats)
    }

    /// The embedded language in LF is declared in a construct that looks like this: `target C;`, `target Python`.
    /// This is the first thing in the file (although there may be comments before).
    fn find_lf_target_language(&self, bytes: &[u8]) -> Option<LanguageType> {
        use regex::bytes::Regex;
        static LF_TARGET_REGEX: Lazy<Regex> =
            Lazy::new(|| Regex::new(r#"(?m)\btarget\s+(\w+)\s*($|;|\{)"#).unwrap());
        LF_TARGET_REGEX.captures(bytes).and_then(|captures| {
            let name = captures.get(1).unwrap().as_bytes();
            if name == b"CCpp" {
                // this is a special alias for the C target in LF
                Some(C)
            } else {
                let name_str = &String::from_utf8_lossy(name);
                let by_name = LanguageType::from_name(name_str);
                if by_name.is_none() {
                    trace!("LF target not recognized: {}", name_str);
                }
                by_name
            }
        })
    }
}

#[inline]
fn count_simple_lines(
    text: &[u8],
    is_fortran: bool,
    is_literate: bool,
    comments: &[&str],
) -> (usize, usize, usize) {
    let mut blanks = 0usize;
    let mut code = 0usize;
    let mut comment_lines = 0usize;
    let mut pos = 0;
    let len = text.len();

    if comments.is_empty() {
        while pos < len {
            let start = pos;
            let end = match memchr::memchr(b'\n', &text[pos..]) {
                Some(off) => pos + off + 1,
                None => len,
            };
            pos = end;
            let line = &text[start..end];
            let (s, e) = line.trim_bounds();
            if s == e {
                blanks += 1;
            } else if is_literate {
                comment_lines += 1;
            } else {
                code += 1;
            }
        }
    } else if is_fortran {
        while pos < len {
            let start = pos;
            let end = match memchr::memchr(b'\n', &text[pos..]) {
                Some(off) => pos + off + 1,
                None => len,
            };
            pos = end;
            let line = &text[start..end];
            let (s, e) = line.trim_bounds();
            if s == e {
                blanks += 1;
            } else if is_literate
                || comments
                    .iter()
                    .any(|c| fast_starts_with(line, c.as_bytes()))
            {
                comment_lines += 1;
            } else {
                code += 1;
            }
        }
    } else {
        while pos < len {
            let start = pos;
            let end = match memchr::memchr(b'\n', &text[pos..]) {
                Some(off) => pos + off + 1,
                None => len,
            };
            pos = end;
            let line = &text[start..end];
            let (s, e) = line.trim_bounds();
            if s == e {
                blanks += 1;
            } else if is_literate
                || comments
                    .iter()
                    .any(|c| fast_starts_with(&line[s..e], c.as_bytes()))
            {
                comment_lines += 1;
            } else {
                code += 1;
            }
        }
    }

    (blanks, code, comment_lines)
}

#[inline]
fn apply_child_context(
    stats: &mut CodeStats,
    syntax: &SyntaxCounter,
    language: LanguageContext,
    blob: CodeStats,
) {
    match language {
        LanguageContext::Markdown { balanced, language } => {
            // Add the lines for the code fences.
            stats.comments += if balanced { 2 } else { 1 };
            // Add the code inside the fence to the stats.
            *stats.blobs.entry(language).or_default() += blob;
        }
        LanguageContext::Rust => {
            // Add all the markdown blobs.
            *stats.blobs.entry(LanguageType::Markdown).or_default() += blob;
        }
        LanguageContext::LinguaFranca => {
            let child_lang = syntax.get_lf_target_language();
            *stats.blobs.entry(child_lang).or_default() += blob;
        }
        LanguageContext::Html { language } => {
            stats.code += 1;
            // Add all the markdown blobs.
            *stats.blobs.entry(language).or_default() += blob;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{fs, path::Path};

    #[test]
    fn rust_allows_nested() {
        assert!(LanguageType::Rust.allows_nested());
    }

    fn assert_stats(stats: &CodeStats, blanks: usize, code: usize, comments: usize) {
        assert_eq!(stats.blanks, blanks, "expected {} blank lines", blanks);
        assert_eq!(stats.code, code, "expected {} code lines", code);
        assert_eq!(
            stats.comments, comments,
            "expected {} comment lines",
            comments
        );
    }

    #[test]
    fn jupyter_notebook_has_correct_totals() {
        let sample_notebook =
            fs::read_to_string(Path::new("tests").join("data").join("jupyter.ipynb")).unwrap();

        let stats = LanguageType::Jupyter
            .parse_jupyter(sample_notebook.as_bytes(), &Config::default())
            .unwrap();

        assert_stats(&stats, 115, 528, 333);
    }

    #[test]
    fn lf_embedded_language_is_counted() {
        let file_text =
            fs::read_to_string(Path::new("tests").join("data").join("linguafranca.lf")).unwrap();

        let stats = LinguaFranca.parse_from_str(file_text, &Config::default());

        assert_stats(&stats, 9, 11, 8);

        assert_eq!(stats.blobs.len(), 1, "num embedded languages");
        let rust_stats = stats.blobs.get(&Rust).expect("should have a Rust entry");
        assert_stats(rust_stats, 2, 5, 1);
    }

    #[test]
    fn rust_doc_comment_after_quoted_line_and_blank_line() {
        let code = "let x = \"hello\";\n\n/// doc comment\nfn f() {}\n";
        let stats = Rust.parse_from_str(code, &Config::default());
        assert_stats(&stats, 1, 2, 0);
        let md = stats
            .blobs
            .get(&Markdown)
            .expect("expected Markdown doc blob");
        assert_stats(md, 0, 0, 1);
    }

    #[test]
    fn bom_utf8_and_utf16_files_parse_correctly() {
        let dir = tempfile::TempDir::new().unwrap();
        let src = "// comment\nfn main() {\n    println!(\"hi\");\n}\n";

        // UTF-8 with BOM
        let utf8_path = dir.path().join("utf8_bom.rs");
        let mut utf8_bytes = vec![0xEF, 0xBB, 0xBF];
        utf8_bytes.extend_from_slice(src.as_bytes());
        fs::write(&utf8_path, utf8_bytes).unwrap();
        let report = Rust.parse(utf8_path, &Config::default()).unwrap();
        assert_stats(&report.stats, 0, 3, 1);

        // UTF-16LE with BOM
        let utf16le_path = dir.path().join("utf16le_bom.rs");
        let mut utf16le_bytes = vec![0xFF, 0xFE];
        for u in src.encode_utf16() {
            utf16le_bytes.extend_from_slice(&u.to_le_bytes());
        }
        fs::write(&utf16le_path, utf16le_bytes).unwrap();
        let report = Rust.parse(utf16le_path, &Config::default()).unwrap();
        assert_stats(&report.stats, 0, 3, 1);

        // UTF-16BE with BOM
        let utf16be_path = dir.path().join("utf16be_bom.rs");
        let mut utf16be_bytes = vec![0xFE, 0xFF];
        for u in src.encode_utf16() {
            utf16be_bytes.extend_from_slice(&u.to_be_bytes());
        }
        fs::write(&utf16be_path, utf16be_bytes).unwrap();
        let report = Rust.parse(utf16be_path, &Config::default()).unwrap();
        assert_stats(&report.stats, 0, 3, 1);

        // UTF-8 BOM with invalid UTF-8 byte in a Jupyter notebook falls back to lossy decoding
        let nb_path = dir.path().join("bom_invalid.ipynb");
        let mut nb_bytes = vec![0xEF, 0xBB, 0xBF];
        nb_bytes.extend_from_slice(br#"{"cells":[{"cell_type":"code","source":["x = 1\n","#);
        nb_bytes.push(b'"');
        nb_bytes.push(0xFF);
        nb_bytes.extend_from_slice(
            br#"\n"]}],"metadata":{"kernelspec":{"language":"python"},"language_info":{}}}"#,
        );
        fs::write(&nb_path, nb_bytes).unwrap();
        let report = Jupyter.parse(nb_path, &Config::default()).unwrap();
        assert_eq!(report.stats.code, 2);
    }

    #[test]
    fn long_backtick_and_unclosed_script_lines_stay_linear() {
        let mut md = vec![b'`'; 50_000];
        md.push(b'\n');
        let stats = Markdown.parse_from_slice(&md, &Config::default());
        assert_stats(&stats, 0, 0, 1);

        let html = "<script ".repeat(5_000);
        let stats = Html.parse_from_str(&html, &Config::default());
        assert_stats(&stats, 0, 1, 0);
    }
}
