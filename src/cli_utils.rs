use std::{
    fmt,
    io::{self, Write},
    path::Path,
    process,
    str::FromStr,
};

use clap::crate_version;
use colored::{Color, ColoredString, Colorize};
use num_format::ToFormattedString;

use crate::input::Format;
use tokei::{CodeStats, Language, LanguageType, Languages, Report, Sort};

const IDENT_INACCURATE: &str = "(!)";
const EIGHTH_BLOCKS: [char; 9] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

pub fn crate_version() -> String {
    if Format::supported().is_empty() {
        format!(
            "{} compiled without serialization formats.",
            crate_version!()
        )
    } else {
        format!(
            "{} compiled with serialization support: {}",
            crate_version!(),
            Format::supported().join(", ")
        )
    }
}

pub fn setup_logger(verbose_option: u64) {
    use log::LevelFilter;

    let mut builder = env_logger::Builder::new();

    let filter_level = match verbose_option {
        1 => LevelFilter::Warn,
        2 => LevelFilter::Debug,
        3 => LevelFilter::Trace,
        _ => LevelFilter::Error,
    };

    builder.filter(None, filter_level);
    builder.init();
}

pub fn parse_or_exit<T>(s: impl AsRef<str>) -> T
where
    T: FromStr,
    T::Err: fmt::Display,
{
    T::from_str(s.as_ref()).unwrap_or_else(|e| {
        eprintln!("Error:\n{}", e);
        process::exit(1);
    })
}

#[non_exhaustive]
#[derive(Debug, Copy, Clone)]
pub enum NumberFormatStyle {
    // 1234
    Plain,
    // 1,234 (Default)
    Commas,
    // 1.234
    Dots,
    // 1_234
    Underscores,
}

impl Default for NumberFormatStyle {
    fn default() -> Self {
        Self::Commas
    }
}

impl FromStr for NumberFormatStyle {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "plain" => Ok(Self::Plain),
            "commas" => Ok(Self::Commas),
            "dots" => Ok(Self::Dots),
            "underscores" => Ok(Self::Underscores),
            _ => Err(format!(
                "Expected 'plain', 'commas', 'underscores', or 'dots' for num-format, but got '{}'",
                s,
            )),
        }
    }
}

impl NumberFormatStyle {
    fn separator(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Commas => ",",
            Self::Dots => ".",
            Self::Underscores => "_",
        }
    }

    pub fn get_format(self) -> Result<num_format::CustomFormat, num_format::Error> {
        num_format::CustomFormat::builder()
            .grouping(num_format::Grouping::Standard)
            .separator(self.separator())
            .build()
    }
}

#[derive(Clone, Copy)]
struct Palette {
    truecolor: bool,
}

impl Palette {
    fn detect() -> Self {
        let truecolor = std::env::var("COLORTERM")
            .map(|v| {
                let v = v.to_ascii_lowercase();
                v == "truecolor" || v == "24bit"
            })
            .unwrap_or(false);
        Self { truecolor }
    }

    fn lang_color(self, lang: LanguageType) -> Color {
        if self.truecolor {
            let (r, g, b) = match lang {
                LanguageType::Rust => (240, 136, 62),
                LanguageType::JavaScript | LanguageType::Jsx => (241, 224, 90),
                LanguageType::TypeScript | LanguageType::Tsx => (79, 156, 249),
                LanguageType::Python | LanguageType::Cython => (83, 155, 245),
                LanguageType::Go => (0, 173, 216),
                LanguageType::C | LanguageType::CHeader => (148, 163, 184),
                LanguageType::Cpp | LanguageType::CppHeader | LanguageType::CppModule => {
                    (243, 108, 148)
                }
                LanguageType::CSharp => (78, 201, 128),
                LanguageType::Java | LanguageType::Kotlin => (224, 152, 74),
                LanguageType::Ruby | LanguageType::RubyHtml => (224, 92, 85),
                LanguageType::Html | LanguageType::Svelte | LanguageType::Xml => (255, 145, 135),
                LanguageType::Css | LanguageType::Sass => (178, 140, 248),
                LanguageType::Vue => (65, 184, 131),
                LanguageType::Bash
                | LanguageType::Sh
                | LanguageType::Zsh
                | LanguageType::Fish
                | LanguageType::PowerShell => (126, 231, 135),
                LanguageType::Json | LanguageType::Jsonnet => (227, 179, 65),
                LanguageType::Toml => (188, 140, 255),
                LanguageType::Yaml => (247, 120, 186),
                LanguageType::Markdown
                | LanguageType::Mdx
                | LanguageType::Text
                | LanguageType::AsciiDoc => (121, 192, 255),
                LanguageType::Swift => (240, 101, 72),
                LanguageType::Zig => (236, 165, 92),
                LanguageType::Sql => (86, 212, 221),
                LanguageType::Dockerfile => (76, 166, 248),
                LanguageType::Nix => (126, 186, 228),
                LanguageType::Lua => (124, 152, 251),
                LanguageType::Php | LanguageType::Blade => (144, 148, 214),
                _ => {
                    const FALLBACK: [(u8, u8, u8); 8] = [
                        (121, 192, 255),
                        (126, 231, 135),
                        (240, 136, 62),
                        (188, 140, 255),
                        (227, 179, 65),
                        (86, 212, 221),
                        (255, 161, 152),
                        (247, 120, 186),
                    ];
                    FALLBACK[(lang as usize) % FALLBACK.len()]
                }
            };
            Color::TrueColor { r, g, b }
        } else {
            match lang {
                LanguageType::Rust
                | LanguageType::Html
                | LanguageType::Ruby
                | LanguageType::Swift => Color::Red,
                LanguageType::JavaScript
                | LanguageType::Json
                | LanguageType::Java
                | LanguageType::Zig => Color::Yellow,
                LanguageType::Bash
                | LanguageType::Sh
                | LanguageType::Zsh
                | LanguageType::Vue
                | LanguageType::CSharp => Color::Green,
                LanguageType::TypeScript
                | LanguageType::Tsx
                | LanguageType::Python
                | LanguageType::Dockerfile
                | LanguageType::Lua => Color::Blue,
                LanguageType::Go
                | LanguageType::Markdown
                | LanguageType::Sql
                | LanguageType::Nix => Color::Cyan,
                LanguageType::Toml
                | LanguageType::Yaml
                | LanguageType::Css
                | LanguageType::Sass
                | LanguageType::Cpp
                | LanguageType::Php => Color::Magenta,
                _ => {
                    const FALLBACK: [Color; 6] = [
                        Color::Cyan,
                        Color::Green,
                        Color::Yellow,
                        Color::Magenta,
                        Color::Blue,
                        Color::Red,
                    ];
                    FALLBACK[(lang as usize) % FALLBACK.len()]
                }
            }
        }
    }

    fn header(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(139, 148, 158).bold()
        } else {
            s.dimmed().bold()
        }
    }

    fn rule(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(56, 64, 74)
        } else {
            s.dimmed()
        }
    }

    fn track(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(44, 51, 60)
        } else {
            s.dimmed()
        }
    }

    fn tree(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(78, 86, 98)
        } else {
            s.dimmed()
        }
    }

    fn zero(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(64, 72, 82)
        } else {
            s.dimmed()
        }
    }

    fn muted(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(139, 148, 158)
        } else {
            s.dimmed()
        }
    }

    fn dim(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(96, 105, 118)
        } else {
            s.dimmed()
        }
    }

    fn accent_bold(&self, s: &str) -> ColoredString {
        if self.truecolor {
            s.truecolor(121, 192, 255).bold()
        } else {
            s.cyan().bold()
        }
    }

    fn other_bar_color(&self) -> Color {
        if self.truecolor {
            Color::TrueColor {
                r: 126,
                g: 231,
                b: 135,
            }
        } else {
            Color::Green
        }
    }
}

struct TableLayout {
    name_w: usize,
    files_w: usize,
    lines_w: usize,
    code_w: usize,
    comments_w: usize,
    blanks_w: usize,
    bar_w: usize,
    show_share: bool,
    rule_w: usize,
}

impl TableLayout {
    #[allow(clippy::too_many_arguments)]
    fn compute(
        columns: usize,
        list_files: bool,
        max_path_w: usize,
        total_files: usize,
        total_lines: usize,
        total_code: usize,
        total_comments: usize,
        total_blanks: usize,
        num_fmt: &num_format::CustomFormat,
    ) -> Self {
        let files_w = total_files
            .to_formatted_string(num_fmt)
            .len()
            .max("Files".len())
            + 1;
        let lines_w = total_lines
            .to_formatted_string(num_fmt)
            .len()
            .max("Lines".len())
            + 2;
        let code_w = total_code
            .to_formatted_string(num_fmt)
            .len()
            .max("Code".len())
            + 2;
        let comments_w = total_comments
            .to_formatted_string(num_fmt)
            .len()
            .max("Comments".len())
            + 1;
        let blanks_w = total_blanks
            .to_formatted_string(num_fmt)
            .len()
            .max("Blanks".len())
            + 2;

        // Share column = 2 spaces + bar_w + 2 spaces + 6 chars ("100.0%" / " <0.1%")
        let fixed_nums = if list_files {
            1 + lines_w + 1 + code_w + 1 + comments_w + 1 + blanks_w
        } else {
            1 + files_w + 1 + lines_w + 1 + code_w + 1 + comments_w + 1 + blanks_w
        };

        let min_name_w = if list_files { 24 } else { 15 };
        let spare = columns.saturating_sub(1 + fixed_nums + min_name_w);
        let show_share = spare >= 18;

        let (name_w, bar_w) = if !show_share {
            let max_name = if list_files {
                columns
                    .saturating_sub(1 + fixed_nums)
                    .min(max_path_w.max(min_name_w))
            } else {
                28
            };
            let nw = columns
                .saturating_sub(1 + fixed_nums)
                .clamp(min_name_w, max_name.max(min_name_w));
            (nw, 0)
        } else if list_files {
            // In -f mode, fit the actual longest path up to full terminal width without huge gaps.
            let bw = if spare >= 50 {
                20
            } else if spare >= 22 {
                10
            } else {
                8
            };
            let share_w = 2 + bw + 2 + 6;
            let avail_name = columns
                .saturating_sub(1 + fixed_nums + share_w)
                .max(min_name_w);
            let nw = avail_name.min(max_path_w.max(min_name_w));
            (nw, bw)
        } else {
            // In summary mode, grow name_w smoothly to ~26 and give extra width to the Share bar.
            let budget = spare.saturating_sub(10); // excludes "  " + "  " + "100.0%"
            let base_bar = 10usize.min(budget);
            let after_base = budget.saturating_sub(base_bar);
            let name_extra = after_base.min(11); // min_name_w (15) + 11 = 26
            let bar_extra = after_base.saturating_sub(name_extra);
            let bw = (base_bar + bar_extra).clamp(8, 36);
            let nw = (min_name_w + name_extra).min(30);
            (nw, bw)
        };

        let share_w = if show_share { 2 + bar_w + 2 + 6 } else { 0 };
        let total_w = 1 + name_w + fixed_nums + share_w;
        let rule_w = total_w.saturating_sub(1);

        Self {
            name_w,
            files_w,
            lines_w,
            code_w,
            comments_w,
            blanks_w,
            bar_w,
            show_share,
            rule_w,
        }
    }
}

pub struct Printer<W> {
    writer: W,
    columns: usize,
    list_files: bool,
    number_format: num_format::CustomFormat,
    palette: Palette,
}

impl<W> Printer<W> {
    pub fn new(
        columns: usize,
        list_files: bool,
        writer: W,
        number_format: num_format::CustomFormat,
    ) -> Self {
        Self {
            columns,
            list_files,
            writer,
            number_format,
            palette: Palette::detect(),
        }
    }
}

impl<W: Write> Printer<W> {
    pub fn print_inaccuracy_warning(&mut self) -> io::Result<()> {
        let msg = format!(
            "Note: results can be inaccurate for languages marked with '{}'",
            IDENT_INACCURATE
        );
        writeln!(self.writer, " {}", msg.yellow())
    }

    pub fn print_all(
        &mut self,
        languages: &Languages,
        sorted_entries: &[(&LanguageType, &Language)],
        compact: bool,
        sort_category: Option<Sort>,
        sort_reverse: bool,
    ) -> io::Result<()> {
        let total = languages.total();
        let total_files: usize = total.children.values().map(Vec::len).sum();
        let total_lines = total.lines();

        let visible: Vec<(&LanguageType, &Language)> = sorted_entries
            .iter()
            .copied()
            .filter(|(_, l)| !l.is_empty())
            .collect();

        let max_path_w = if self.list_files {
            visible
                .iter()
                .flat_map(|(_, l)| l.reports.iter())
                .map(|r| r.name.to_string_lossy().chars().count() + 4)
                .max()
                .unwrap_or(24)
        } else {
            0
        };

        let layout = TableLayout::compute(
            self.columns,
            self.list_files,
            max_path_w,
            total_files,
            total_lines,
            total.code,
            total.comments,
            total.blanks,
            &self.number_format,
        );

        // Top GitHub-style segmented language bar (in summary view or multi-language -f view).
        if layout.show_share && total_lines > 0 && (!self.list_files || visible.len() > 1) {
            self.print_top_bar(&visible, total_lines, layout.rule_w)?;
            writeln!(self.writer)?;
        }

        self.print_header(&layout)?;

        if self.list_files {
            self.print_files_body(
                &visible,
                &layout,
                total_lines,
                compact,
                sort_category,
                sort_reverse,
            )?;
        } else {
            self.print_summary_body(&visible, &layout, total_lines, compact)?;
        }

        self.print_total(&total, total_files, &layout)
    }

    fn print_top_bar(
        &mut self,
        entries: &[(&LanguageType, &Language)],
        total_lines: usize,
        bar_width: usize,
    ) -> io::Result<()> {
        // Compute each language's summarized line count and sort descending for the top bar.
        let mut slices: Vec<(LanguageType, usize)> = entries
            .iter()
            .map(|&(ty, lang)| (*ty, lang.summarise().lines()))
            .filter(|&(_, lines)| lines > 0)
            .collect();

        if slices.is_empty() || bar_width == 0 {
            return Ok(());
        }

        slices.sort_by(|a, b| b.1.cmp(&a.1));

        // Scale legend count with bar width so wider terminals show more top languages before "Other".
        let max_named = if bar_width >= 108 {
            6
        } else if bar_width >= 92 {
            5
        } else {
            4
        };

        struct Segment {
            label: String,
            color: Color,
            lines: usize,
        }

        let mut segments: Vec<Segment> = Vec::new();
        if slices.len() <= max_named + 1 {
            for (ty, lines) in slices {
                segments.push(Segment {
                    label: ty.name().to_string(),
                    color: self.palette.lang_color(ty),
                    lines,
                });
            }
        } else {
            for (ty, lines) in slices.iter().take(max_named) {
                segments.push(Segment {
                    label: ty.name().to_string(),
                    color: self.palette.lang_color(*ty),
                    lines: *lines,
                });
            }
            let other_lines: usize = slices.iter().skip(max_named).map(|(_, l)| *l).sum();
            if other_lines > 0 {
                segments.push(Segment {
                    label: "Other".to_string(),
                    color: self.palette.other_bar_color(),
                    lines: other_lines,
                });
            }
        }

        // Largest-remainder allocation so widths sum to exactly `bar_width`.
        let n = segments.len();
        let mut widths = vec![0usize; n];
        let mut remainders: Vec<(usize, f64)> = Vec::with_capacity(n);
        let mut used = 0usize;

        for (i, seg) in segments.iter().enumerate() {
            let exact = (seg.lines as f64 / total_lines as f64) * bar_width as f64;
            let base = (exact.floor() as usize).max(1);
            widths[i] = base;
            used += base;
            remainders.push((i, exact - exact.floor()));
        }

        if used > bar_width {
            // Trim excess from the widest segments.
            let mut excess = used - bar_width;
            while excess > 0 {
                if let Some((idx, _)) = widths.iter().enumerate().max_by_key(|&(_, w)| *w) {
                    if widths[idx] > 1 {
                        widths[idx] -= 1;
                        excess -= 1;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
        } else if used < bar_width {
            let mut rem = bar_width - used;
            remainders.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            for (idx, _) in remainders {
                if rem == 0 {
                    break;
                }
                widths[idx] += 1;
                rem -= 1;
            }
        }

        // Render segmented bar.
        write!(self.writer, " ")?;
        for (seg, &w) in segments.iter().zip(widths.iter()) {
            if w > 0 {
                let piece = "━".repeat(w);
                write!(self.writer, "{}", piece.color(seg.color))?;
            }
        }
        writeln!(self.writer)?;

        // Render compact legend (respecting bar_width so it doesn't wrap awkwardly).
        write!(self.writer, " ")?;
        let mut col = 0usize;
        for (i, seg) in segments.iter().enumerate() {
            let pct = (seg.lines as f64 / total_lines as f64) * 100.0;
            let text = if pct < 0.05 {
                format!("{} <0.1%", seg.label)
            } else {
                format!("{} {:.1}%", seg.label, pct)
            };
            let item_w = 2 + text.chars().count(); // "● " + text
            let sep_w = if i == 0 { 0 } else { 3 };
            if i > 0 && col + sep_w + item_w > bar_width {
                break;
            }
            if i > 0 {
                write!(self.writer, "   ")?;
                col += sep_w;
            }
            write!(
                self.writer,
                "{} {}",
                "●".color(seg.color),
                self.palette.muted(&text)
            )?;
            col += item_w;
        }
        writeln!(self.writer)
    }

    fn print_header(&mut self, layout: &TableLayout) -> io::Result<()> {
        let label = if self.list_files {
            "Language / File"
        } else {
            "Language"
        };

        write!(
            self.writer,
            " {}",
            self.palette
                .header(&format!("{:<w$}", label, w = layout.name_w))
        )?;
        if !self.list_files {
            write!(
                self.writer,
                " {}",
                self.palette
                    .header(&format!("{:>w$}", "Files", w = layout.files_w))
            )?;
        }
        write!(
            self.writer,
            " {} {} {} {}",
            self.palette
                .header(&format!("{:>w$}", "Lines", w = layout.lines_w)),
            self.palette
                .header(&format!("{:>w$}", "Code", w = layout.code_w)),
            self.palette
                .header(&format!("{:>w$}", "Comments", w = layout.comments_w)),
            self.palette
                .header(&format!("{:>w$}", "Blanks", w = layout.blanks_w)),
        )?;
        if layout.show_share {
            write!(self.writer, "  {}", self.palette.header("Share"))?;
        }
        writeln!(self.writer)?;

        let rule = "─".repeat(layout.rule_w);
        writeln!(self.writer, " {}", self.palette.rule(&rule))
    }

    fn print_summary_body(
        &mut self,
        entries: &[(&LanguageType, &Language)],
        layout: &TableLayout,
        total_lines: usize,
        compact: bool,
    ) -> io::Result<()> {
        for &(ty, language) in entries {
            let color = self.palette.lang_color(*ty);
            let lines = language.lines();

            // Parent language row
            self.write_lang_label(ty.name(), color, language.inaccurate, layout.name_w)?;
            self.write_num_files(language.reports.len(), layout.files_w, false)?;
            self.write_stat_cells(
                lines,
                language.code,
                language.comments,
                language.blanks,
                layout,
                false,
            )?;
            if layout.show_share {
                self.write_share_cell(lines, total_lines, color, layout.bar_w, false)?;
            }
            writeln!(self.writer)?;

            // Embedded child languages
            if !compact && !language.children.is_empty() {
                let mut children: Vec<(LanguageType, usize, usize, usize, usize)> = language
                    .children
                    .iter()
                    .filter(|(_, reports)| !reports.is_empty())
                    .map(|(&child_ty, reports)| {
                        let mut code = 0;
                        let mut comments = 0;
                        let mut blanks = 0;
                        for s in reports.iter().map(|r| r.stats.summarise()) {
                            code += s.code;
                            comments += s.comments;
                            blanks += s.blanks;
                        }
                        (child_ty, reports.len(), code, comments, blanks)
                    })
                    .collect();

                children.sort_by(|a, b| (b.2 + b.3 + b.4).cmp(&(a.2 + a.3 + a.4)));

                let last_idx = children.len().saturating_sub(1);
                for (idx, (child_ty, files, code, comments, blanks)) in
                    children.into_iter().enumerate()
                {
                    let connector = if idx == last_idx { "╰─" } else { "├─" };
                    let child_lines = code + comments + blanks;
                    let child_color = self.palette.lang_color(child_ty);

                    self.write_tree_label("  ", connector, child_ty.name(), layout.name_w)?;
                    self.write_num_files(files, layout.files_w, true)?;
                    self.write_stat_cells(child_lines, code, comments, blanks, layout, true)?;
                    if layout.show_share {
                        self.write_share_cell(
                            child_lines,
                            total_lines,
                            child_color,
                            layout.bar_w,
                            true,
                        )?;
                    }
                    writeln!(self.writer)?;
                }
            }
        }
        Ok(())
    }

    fn print_files_body(
        &mut self,
        entries: &[(&LanguageType, &Language)],
        layout: &TableLayout,
        total_lines: usize,
        compact: bool,
        sort_category: Option<Sort>,
        sort_reverse: bool,
    ) -> io::Result<()> {
        for &(ty, language) in entries {
            let color = self.palette.lang_color(*ty);
            let summary = language.summarise();
            let sum_lines = summary.lines();
            let file_count = language.reports.len();

            // Language group header row: ● Rust (19 files)
            let suffix = if file_count == 1 {
                " (1 file)".to_string()
            } else {
                format!(
                    " ({} files)",
                    file_count.to_formatted_string(&self.number_format)
                )
            };
            self.write_lang_group_label(
                ty.name(),
                &suffix,
                color,
                language.inaccurate,
                layout.name_w,
            )?;
            self.write_stat_cells(
                sum_lines,
                summary.code,
                summary.comments,
                summary.blanks,
                layout,
                false,
            )?;
            if layout.show_share {
                self.write_share_cell(sum_lines, total_lines, color, layout.bar_w, false)?;
            }
            writeln!(self.writer)?;

            // Sort file reports
            let mut reports: Vec<(&Report, CodeStats)> = language
                .reports
                .iter()
                .map(|r| {
                    let s = if compact {
                        r.stats.clone()
                    } else {
                        r.stats.summarise()
                    };
                    (r, s)
                })
                .collect();

            match sort_category {
                Some(Sort::Blanks) => reports.sort_by(|a, b| b.1.blanks.cmp(&a.1.blanks)),
                Some(Sort::Comments) => reports.sort_by(|a, b| b.1.comments.cmp(&a.1.comments)),
                Some(Sort::Code) => reports.sort_by(|a, b| b.1.code.cmp(&a.1.code)),
                Some(Sort::Files) => reports.sort_by(|a, b| a.0.name.cmp(&b.0.name)),
                Some(Sort::Lines) | None => {
                    reports.sort_by(|a, b| {
                        b.1.lines()
                            .cmp(&a.1.lines())
                            .then_with(|| a.0.name.cmp(&b.0.name))
                    });
                }
            }
            if sort_reverse {
                reports.reverse();
            }

            for (report, stats) in reports {
                let lines = stats.lines();
                self.write_file_path_label(&report.name, layout.name_w)?;
                self.write_stat_cells(
                    lines,
                    stats.code,
                    stats.comments,
                    stats.blanks,
                    layout,
                    false,
                )?;
                if layout.show_share {
                    self.write_share_cell(lines, total_lines, color, layout.bar_w, false)?;
                }
                writeln!(self.writer)?;

                if !compact && !report.stats.blobs.is_empty() {
                    let mut blobs: Vec<(LanguageType, CodeStats)> = report
                        .stats
                        .blobs
                        .iter()
                        .map(|(&lang, s)| (lang, s.summarise()))
                        .filter(|(_, s)| s.lines() > 0)
                        .collect();
                    blobs.sort_by(|a, b| b.1.lines().cmp(&a.1.lines()));

                    let last_idx = blobs.len().saturating_sub(1);
                    for (idx, (child_ty, child_stats)) in blobs.into_iter().enumerate() {
                        let connector = if idx == last_idx { "╰─" } else { "├─" };
                        self.write_tree_label("    ", connector, child_ty.name(), layout.name_w)?;
                        self.write_stat_cells(
                            child_stats.lines(),
                            child_stats.code,
                            child_stats.comments,
                            child_stats.blanks,
                            layout,
                            true,
                        )?;
                        writeln!(self.writer)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn print_total(
        &mut self,
        total: &Language,
        total_files: usize,
        layout: &TableLayout,
    ) -> io::Result<()> {
        let rule = "─".repeat(layout.rule_w);
        writeln!(self.writer, " {}", self.palette.rule(&rule))?;

        let label = if self.list_files {
            let suffix = if total_files == 1 {
                " (1 file)".to_string()
            } else {
                format!(
                    " ({} files)",
                    total_files.to_formatted_string(&self.number_format)
                )
            };
            let used = "Total".len() + suffix.len();
            write!(self.writer, " {}", "Total".bold())?;
            if used <= layout.name_w {
                write!(
                    self.writer,
                    "{}{}",
                    self.palette.dim(&suffix),
                    " ".repeat(layout.name_w - used)
                )?;
            } else {
                write!(
                    self.writer,
                    "{}",
                    " ".repeat(layout.name_w.saturating_sub("Total".len()))
                )?;
            }
            None
        } else {
            let mut title = "Total".to_string();
            if total.inaccurate {
                title.push_str(IDENT_INACCURATE);
            }
            Some(title)
        };

        if let Some(title) = label {
            write!(
                self.writer,
                " {}",
                format!("{:<w$}", title, w = layout.name_w).bold()
            )?;
            let files_str = format!(
                "{:>w$}",
                total_files.to_formatted_string(&self.number_format),
                w = layout.files_w
            );
            write!(self.writer, " {}", self.palette.accent_bold(&files_str))?;
        }

        let lines_str = format!(
            "{:>w$}",
            total.lines().to_formatted_string(&self.number_format),
            w = layout.lines_w
        );
        let code_str = format!(
            "{:>w$}",
            total.code.to_formatted_string(&self.number_format),
            w = layout.code_w
        );
        let comments_str = format!(
            "{:>w$}",
            total.comments.to_formatted_string(&self.number_format),
            w = layout.comments_w
        );
        let blanks_str = format!(
            "{:>w$}",
            total.blanks.to_formatted_string(&self.number_format),
            w = layout.blanks_w
        );

        write!(
            self.writer,
            " {} {} {} {}",
            lines_str.bold(),
            self.palette.accent_bold(&code_str),
            self.palette.muted(&comments_str).bold(),
            self.palette.dim(&blanks_str).bold(),
        )?;

        if layout.show_share && total.lines() > 0 {
            let code_pct = (total.code as f64 / total.lines() as f64) * 100.0;
            let cmt_pct = (total.comments as f64 / total.lines() as f64) * 100.0;
            let blk_pct = (total.blanks as f64 / total.lines() as f64) * 100.0;
            let avail = layout.bar_w + 8; // bar_w + 2 spaces + 6-char pct
            let summary = if avail >= 34 {
                format!(
                    "{:.1}% code · {:.1}% cmt · {:.1}% blk",
                    code_pct, cmt_pct, blk_pct
                )
            } else if avail >= 22 {
                format!("{:.1}% code · {:.1}% cmt", code_pct, cmt_pct)
            } else if avail >= 18 {
                format!("{:.0}% code · {:.0}% cmt", code_pct, cmt_pct)
            } else {
                format!("{:.0}% code", code_pct)
            };
            write!(self.writer, "  {}", self.palette.dim(&summary))?;
        }

        writeln!(self.writer)
    }

    fn write_lang_label(
        &mut self,
        name: &str,
        color: Color,
        inaccurate: bool,
        width: usize,
    ) -> io::Result<()> {
        let suffix = if inaccurate { IDENT_INACCURATE } else { "" };
        let avail = width.saturating_sub(2 + suffix.len()); // "● " + suffix
        let display = truncate_right(name, avail);
        let pad = width.saturating_sub(2 + display.chars().count() + suffix.len());
        write!(
            self.writer,
            " {} {}{}{}",
            "●".color(color),
            display.bold(),
            suffix.yellow(),
            " ".repeat(pad)
        )
    }

    fn write_lang_group_label(
        &mut self,
        name: &str,
        suffix: &str,
        color: Color,
        inaccurate: bool,
        width: usize,
    ) -> io::Result<()> {
        let warn = if inaccurate { IDENT_INACCURATE } else { "" };
        let used = 2 + name.chars().count() + warn.len() + suffix.chars().count();
        if used <= width {
            write!(
                self.writer,
                " {} {}{}{}{}",
                "●".color(color),
                name.bold(),
                warn.yellow(),
                self.palette.dim(suffix),
                " ".repeat(width - used)
            )
        } else {
            self.write_lang_label(name, color, inaccurate, width)
        }
    }

    fn write_tree_label(
        &mut self,
        indent: &str,
        connector: &str,
        name: &str,
        width: usize,
    ) -> io::Result<()> {
        let prefix_w = indent.chars().count() + connector.chars().count() + 1;
        let avail = width.saturating_sub(prefix_w);
        let display = truncate_right(name, avail);
        let pad = width.saturating_sub(prefix_w + display.chars().count());
        write!(
            self.writer,
            " {}{} {}{}",
            indent,
            self.palette.tree(connector),
            self.palette.muted(&display),
            " ".repeat(pad)
        )
    }

    fn write_file_path_label(&mut self, path: &Path, width: usize) -> io::Result<()> {
        // Indent by 2 spaces under the language header.
        let avail = width.saturating_sub(2);
        let raw = path.to_string_lossy();
        let display = truncate_left(&raw, avail);
        let display_w = display.chars().count();
        let pad = width.saturating_sub(2 + display_w);

        if let Some(sep_idx) = display.rfind(['/', '\\']) {
            let (dir, file) = display.split_at(sep_idx + 1);
            write!(
                self.writer,
                "   {}{}{}",
                self.palette.dim(dir),
                file.bold(),
                " ".repeat(pad)
            )
        } else {
            write!(self.writer, "   {}{}", display.bold(), " ".repeat(pad))
        }
    }

    fn write_num_files(&mut self, files: usize, width: usize, is_child: bool) -> io::Result<()> {
        let s = format!(
            "{:>w$}",
            files.to_formatted_string(&self.number_format),
            w = width
        );
        if is_child {
            write!(self.writer, " {}", self.palette.dim(&s))
        } else {
            write!(self.writer, " {}", self.palette.muted(&s))
        }
    }

    fn write_stat_cells(
        &mut self,
        lines: usize,
        code: usize,
        comments: usize,
        blanks: usize,
        layout: &TableLayout,
        is_child: bool,
    ) -> io::Result<()> {
        let lines_s = format!(
            "{:>w$}",
            lines.to_formatted_string(&self.number_format),
            w = layout.lines_w
        );
        if is_child {
            write!(self.writer, " {}", self.palette.dim(&lines_s))?;
        } else {
            write!(self.writer, " {}", self.palette.muted(&lines_s))?;
        }

        if code == 0 {
            let z = format!("{:>w$}", "·", w = layout.code_w);
            write!(self.writer, " {}", self.palette.zero(&z))?;
        } else {
            let s = format!(
                "{:>w$}",
                code.to_formatted_string(&self.number_format),
                w = layout.code_w
            );
            if is_child {
                write!(self.writer, " {}", self.palette.muted(&s))?;
            } else {
                write!(self.writer, " {}", s.bold())?;
            }
        }

        if comments == 0 {
            let z = format!("{:>w$}", "·", w = layout.comments_w);
            write!(self.writer, " {}", self.palette.zero(&z))?;
        } else {
            let s = format!(
                "{:>w$}",
                comments.to_formatted_string(&self.number_format),
                w = layout.comments_w
            );
            if is_child {
                write!(self.writer, " {}", self.palette.dim(&s))?;
            } else {
                write!(self.writer, " {}", self.palette.muted(&s))?;
            }
        }

        if blanks == 0 {
            let z = format!("{:>w$}", "·", w = layout.blanks_w);
            write!(self.writer, " {}", self.palette.zero(&z))
        } else {
            let s = format!(
                "{:>w$}",
                blanks.to_formatted_string(&self.number_format),
                w = layout.blanks_w
            );
            write!(self.writer, " {}", self.palette.dim(&s))
        }
    }

    fn write_share_cell(
        &mut self,
        lines: usize,
        total_lines: usize,
        color: Color,
        bar_w: usize,
        is_child: bool,
    ) -> io::Result<()> {
        if total_lines == 0 || lines == 0 {
            let track = "─".repeat(bar_w);
            return write!(self.writer, "  {}       ", self.palette.track(&track));
        }

        let ratio = (lines as f64 / total_lines as f64).clamp(0.0, 1.0);
        let max_eighths = bar_w * 8;
        let eighths = ((ratio * max_eighths as f64).round() as usize)
            .max(1)
            .min(max_eighths);
        let full = eighths / 8;
        let rem = eighths % 8;

        let mut filled = String::with_capacity(full * 3 + 3);
        for _ in 0..full {
            filled.push('█');
        }
        let filled_cells = if rem > 0 {
            filled.push(EIGHTH_BLOCKS[rem]);
            full + 1
        } else {
            full
        };
        let track = "─".repeat(bar_w.saturating_sub(filled_cells));

        let pct = ratio * 100.0;
        let pct_str = if pct < 0.05 {
            " <0.1%".to_string()
        } else {
            format!("{:>5.1}%", pct)
        };
        let styled_pct = if is_child || pct < 5.0 {
            self.palette.dim(&pct_str)
        } else {
            self.palette.muted(&pct_str)
        };

        write!(
            self.writer,
            "  {}{}  {}",
            filled.color(color),
            self.palette.track(&track),
            styled_pct
        )
    }
}

fn truncate_right(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn truncate_left(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out = String::with_capacity(max_chars + 3);
    out.push('…');
    for ch in s.chars().skip(count - (max_chars - 1)) {
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokei::Config;

    #[test]
    fn truncate_handles_utf8_boundaries() {
        assert_eq!(truncate_right("héllo world", 5), "héll…");
        assert_eq!(truncate_left("src/über/filé.rs", 10), "…r/filé.rs");
        assert_eq!(truncate_right("abc", 3), "abc");
        assert_eq!(truncate_left("abc", 3), "abc");
    }

    #[test]
    fn printer_renders_summary_files_and_narrow_widths() {
        let mut languages = Languages::new();
        languages.get_statistics(&["tests/data/rust.rs"], &[], &Config::default());
        let entries: Vec<_> = languages.iter().collect();
        let fmt = NumberFormatStyle::default().get_format().unwrap();

        for (cols, list_files) in [(100, false), (100, true), (65, false), (65, true)] {
            let mut out = Vec::new();
            let mut printer = Printer::new(cols, list_files, &mut out, fmt.clone());
            printer
                .print_all(&languages, &entries, false, None, false)
                .unwrap();
            let rendered = String::from_utf8(out).unwrap();
            assert!(rendered.contains("Rust"));
            assert!(rendered.contains("Total"));
        }
    }
}
