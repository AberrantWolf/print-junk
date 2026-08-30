//! Convert source input (Plaintext / Markdown / HTML) into Typst body markup,
//! applying user page-break rules first.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::ops::Range;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::asset::AssetRegistry;
use crate::config::{BreakPosition, PageBreakRule};
use crate::math::MathRenderer;
use crate::outline::{OutlineEntry, SECTION_MARK, strip_markers};
use crate::typst_table::{Align, Cell, Table as TypstTable};
use crate::{AssetResolver, ConversionOptions, ImportStats, MathProfile, PreparedDocument};

/// Characters that carry markup meaning in Typst and must be backslash-escaped
/// when emitting literal text. Brackets are included so literal `[`/`]` don't
/// open or close content blocks (notably inside table cells and links).
const INLINE_SPECIALS: &[char] = &[
    '\\', '`', '*', '_', '^', '#', '$', '<', '>', '@', '~', '=', '-', '+', '[', ']',
];

pub(crate) fn prepare_plaintext(text: &str, rules: &[PageBreakRule]) -> PreparedDocument {
    let body = paginate(text, rules)
        .iter()
        .map(|page| plaintext_to_typst(page))
        .collect::<Vec<_>>()
        .join("\n\n#pagebreak()\n\n");
    PreparedDocument {
        body,
        assets: Vec::new(),
        outline: Vec::new(),
        title: None,
        stats: ImportStats::default(),
    }
}

/// Preserve exact-line page-break rules in structured HTML by inserting a
/// private empty element that the DOM importer recognizes.
pub(crate) fn pagebreak_html(text: &str, rules: &[PageBreakRule]) -> String {
    paginate(text, rules).join("\n<div data-print-junk-pagebreak></div>\n")
}

// =============================================================================
// Page-break splitting
// =============================================================================

fn line_matches(line: &str, pattern: &str) -> bool {
    let pattern = pattern.trim();
    !pattern.is_empty() && line.trim() == pattern
}

/// Split source text into page chunks at lines matching a rule.
fn paginate(text: &str, rules: &[PageBreakRule]) -> Vec<String> {
    let mut pages: Vec<String> = vec![String::new()];
    for line in text.lines() {
        match rules.iter().find(|r| line_matches(line, &r.pattern)) {
            Some(rule) => match rule.position {
                BreakPosition::Replace => pages.push(String::new()),
                BreakPosition::Before => {
                    pages.push(String::new());
                    push_line(&mut pages, line);
                }
                BreakPosition::After => {
                    push_line(&mut pages, line);
                    pages.push(String::new());
                }
            },
            None => push_line(&mut pages, line),
        }
    }
    let out: Vec<String> = pages.into_iter().filter(|p| !p.trim().is_empty()).collect();
    if out.is_empty() {
        vec![String::new()]
    } else {
        out
    }
}

/// Markdown-aware form of [`paginate`]. Exact-line rules are ignored inside
/// fenced/indented code and display math so preprocessing cannot split a
/// protected construct into two invalid parser inputs.
fn paginate_markdown(text: &str, rules: &[PageBreakRule]) -> Vec<String> {
    let mut pages = vec![String::new()];
    let protected = markdown_protected_ranges(text);
    let mut offset = 0usize;
    for line in text.lines() {
        let line_range = offset..offset + line.len();
        offset += line.len() + 1; // `lines()` removes the newline.
        if protected
            .iter()
            .any(|range| ranges_overlap(&line_range, range))
        {
            push_line(&mut pages, line);
            continue;
        }
        match rules.iter().find(|r| line_matches(line, &r.pattern)) {
            Some(rule) => match rule.position {
                BreakPosition::Replace => pages.push(String::new()),
                BreakPosition::Before => {
                    pages.push(String::new());
                    push_line(&mut pages, line);
                }
                BreakPosition::After => {
                    push_line(&mut pages, line);
                    pages.push(String::new());
                }
            },
            None => push_line(&mut pages, line),
        }
    }
    let pages: Vec<_> = pages
        .into_iter()
        .filter(|page| !page.trim().is_empty())
        .collect();
    if pages.is_empty() {
        vec![String::new()]
    } else {
        pages
    }
}

fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn markdown_protected_ranges(text: &str) -> Vec<Range<usize>> {
    // Raw delimiter pairing supplements parser events: content such as `-----`
    // can be interpreted as a thematic break before the math extension claims
    // the block, but a page-break rule still must not split its `$$` pair.
    let mut ranges = display_math_ranges(text);
    let mut code_block_start = None;
    for (event, range) in Parser::new_ext(text, markdown_options(false)).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => code_block_start = Some(range.start),
            Event::End(TagEnd::CodeBlock) => {
                if let Some(start) = code_block_start.take() {
                    ranges.push(start..range.end);
                }
            }
            Event::Code(_) | Event::InlineMath(_) | Event::DisplayMath(_) => ranges.push(range),
            _ => {}
        }
    }
    ranges
}

fn display_math_ranges(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut open = None;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'$' && bytes[i + 1] == b'$' {
            let backslashes = bytes[..i]
                .iter()
                .rev()
                .take_while(|&&byte| byte == b'\\')
                .count();
            if backslashes % 2 == 0 {
                if let Some(start) = open.take() {
                    ranges.push(start..i + 2);
                } else {
                    open = Some(i);
                }
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    ranges
}

fn markdown_options(smart: bool) -> Options {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_MATH);
    if smart {
        options.insert(Options::ENABLE_SMART_PUNCTUATION);
    }
    options
}

fn push_line(pages: &mut [String], line: &str) {
    if let Some(last) = pages.last_mut() {
        last.push_str(line);
        last.push('\n');
    }
}

// =============================================================================
// Plaintext → Typst
// =============================================================================

pub(crate) fn escape_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        // Never let source text forge an importer section marker.
        if ch == SECTION_MARK {
            continue;
        }
        if INLINE_SPECIALS.contains(&ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Drop [`SECTION_MARK`] from text emitted verbatim (code blocks), so raw source
/// can never counterfeit a section marker the way [`escape_inline`] guards
/// escaped text.
fn strip_section_mark(s: &str) -> Cow<'_, str> {
    if s.contains(SECTION_MARK) {
        Cow::Owned(s.chars().filter(|&c| c != SECTION_MARK).collect())
    } else {
        Cow::Borrowed(s)
    }
}

/// Escape one plaintext line: inline specials everywhere, plus a leading numbered
/// enumerator separator (`1.` / `2)`) so it isn't read as a Typst list.
fn escape_plaintext_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
    let digits = chars[lead..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();

    let mut enum_sep: Option<usize> = None;
    if digits > 0 {
        let sep_i = lead + digits;
        if let Some(&sep) = chars.get(sep_i)
            && (sep == '.' || sep == ')')
            && chars.get(sep_i + 1).is_none_or(|c| *c == ' ')
        {
            enum_sep = Some(sep_i);
        }
    }

    let mut out = String::with_capacity(chars.len() + 4);
    for (i, &ch) in chars.iter().enumerate() {
        if INLINE_SPECIALS.contains(&ch) || Some(i) == enum_sep {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn plaintext_to_typst(text: &str) -> String {
    // Escape each line; blank lines survive so Typst sees paragraph breaks.
    let mut out = String::new();
    for line in text.lines() {
        out.push_str(&escape_plaintext_line(line));
        out.push('\n');
    }
    out
}

// =============================================================================
// Markdown → Typst
// =============================================================================

fn heading_level_num(level: HeadingLevel) -> usize {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Streaming state for one Markdown conversion. The editable path uses a
/// non-recording context ([`NoAssets`], no outline); [`import_markdown`] uses a
/// recording one so headings become [`OutlineEntry`]s and images are resolved.
struct MdCtx<'r> {
    assets: AssetRegistry<'r>,
    math: MathRenderer,
    stats: ImportStats,
    /// `Some` while recording a document outline: each heading is wrapped in
    /// [`SECTION_MARK`]s and pushed here. `None` for the editable path, which
    /// emits plain headings and no markers (byte-identical to before).
    outline: Option<Vec<OutlineEntry>>,
    /// While a heading is open under a recording context: its entry index and a
    /// plain-text accumulator for the entry title.
    heading: Option<(usize, String)>,
    /// While a resolved image is open: drop its alt-text run.
    in_image: bool,
}

impl<'r> MdCtx<'r> {
    fn new(resolver: &'r dyn AssetResolver, record: bool) -> Self {
        Self {
            assets: AssetRegistry::new(resolver),
            math: MathRenderer::default(),
            stats: ImportStats::default(),
            outline: record.then(Vec::new),
            heading: None,
            in_image: false,
        }
    }

    /// Open a heading: plant a section marker and begin recording its title when
    /// this context records an outline, else emit a plain `= ` heading.
    fn start_heading(&mut self, out: &mut String, level: HeadingLevel) {
        let depth = heading_level_num(level);
        out.push('\n');
        if let Some(outline) = &mut self.outline {
            let idx = outline.len();
            outline.push(OutlineEntry {
                id: format!("md-{idx}"),
                level: u8::try_from(depth).unwrap_or(u8::MAX),
                title: String::new(),
                offset: 0, // filled in by strip_markers
            });
            out.push(SECTION_MARK);
            let _ = write!(out, "{idx}");
            out.push(SECTION_MARK);
            self.heading = Some((idx, String::new()));
        }
        for _ in 0..depth {
            out.push('=');
        }
        out.push(' ');
    }

    /// Close a heading: store the accumulated plain text on its outline entry.
    fn end_heading(&mut self, out: &mut String) {
        if let Some((idx, title)) = self.heading.take()
            && let Some(outline) = self.outline.as_mut()
            && let Some(entry) = outline.get_mut(idx)
        {
            entry.title = title.trim().to_string();
        }
        out.push_str("\n\n");
    }

    /// Record heading title text while a heading is open (ignored otherwise).
    fn note_heading_text(&mut self, text: &str) {
        if let Some((_, title)) = &mut self.heading {
            title.push_str(text);
        }
    }

    fn render_math(&mut self, tex: &str, display: bool) -> String {
        self.note_heading_text(&strip_section_mark(tex));
        self.math.render(
            tex,
            display,
            MathProfile::Author,
            &mut self.assets,
            &mut self.stats,
        )
    }
}

/// Drive the Markdown parser into Typst markup through `ctx`.
fn markdown_events(md: &str, smart: bool, ctx: &mut MdCtx) -> String {
    let parser = Parser::new_ext(md, markdown_options(smart));

    let mut out = String::new();
    // For each open list: the running ordered index, or None for a bullet list.
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut in_code_block = false;
    // Set while accumulating a Markdown table; cells contain only inline content.
    let mut table: Option<TableBuilder> = None;

    for event in parser {
        // Inside a table, inline content is routed into the current cell and the
        // structural events build up the grid; everything else is suppressed.
        if let Some(tb) = table.as_mut() {
            if tb.handle(&event, ctx) {
                continue;
            }
            // End(Table) falls through here so we can flush and clear the state.
            if matches!(event, Event::End(TagEnd::Table)) {
                out.push_str(&table.take().expect("in table").render());
                continue;
            }
        }

        // Drop the alt-text run of a successfully-resolved image.
        if ctx.in_image {
            if matches!(event, Event::End(TagEnd::Image)) {
                ctx.in_image = false;
            }
            continue;
        }

        match event {
            Event::Start(Tag::Table(aligns)) => table = Some(TableBuilder::new(aligns)),
            Event::Start(Tag::Heading { level, .. }) => ctx.start_heading(&mut out, level),
            Event::End(TagEnd::Heading(_)) => ctx.end_heading(&mut out),
            Event::End(TagEnd::Paragraph) => out.push_str("\n\n"),

            Event::Start(Tag::Emphasis) | Event::End(TagEnd::Emphasis) => out.push('_'),
            Event::Start(Tag::Strong) | Event::End(TagEnd::Strong) => out.push('*'),
            Event::Start(Tag::Strikethrough) => out.push_str("#strike["),

            Event::Start(Tag::BlockQuote(_)) => out.push_str("#quote(block: true)[\n"),
            Event::End(TagEnd::BlockQuote(_)) => out.push_str("]\n\n"),

            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block = true;
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                out.push_str("```");
                out.push_str(&lang);
                out.push('\n');
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                out.push_str("```\n\n");
            }

            Event::Start(Tag::List(start)) => list_stack.push(start),
            Event::End(TagEnd::List(_)) => {
                list_stack.pop();
                if list_stack.is_empty() {
                    out.push('\n');
                }
            }
            Event::Start(Tag::Item) => {
                let depth = list_stack.len().saturating_sub(1);
                out.push('\n');
                for _ in 0..depth {
                    out.push_str("  ");
                }
                match list_stack.last_mut() {
                    Some(Some(n)) => {
                        let _ = write!(out, "{n}. ");
                        *n += 1;
                    }
                    _ => out.push_str("- "),
                }
            }

            // A resolvable image becomes a Typst `image()`; its alt-text run is
            // then dropped. An unresolvable one falls through to its alt text (the
            // only behavior available on the editable, asset-less path).
            Event::Start(Tag::Image { dest_url, .. }) => {
                if let Some(name) = ctx.assets.image(&dest_url) {
                    let _ = write!(out, "#box(image(\"{name}\"))");
                    ctx.in_image = true;
                }
            }

            Event::Start(Tag::Link { dest_url, .. }) => {
                let _ = write!(out, "#link(\"{}\")[", escape_url(&dest_url));
            }
            // Close both inline wrappers (strikethrough and links) with `]`.
            Event::End(TagEnd::Strikethrough | TagEnd::Link) => out.push(']'),

            Event::Text(t) => {
                let t = strip_section_mark(&t);
                if in_code_block {
                    out.push_str(&t);
                } else {
                    out.push_str(&escape_inline(&t));
                }
                ctx.note_heading_text(&t);
            }
            Event::Code(t) => {
                out.push('`');
                out.push_str(&t);
                out.push('`');
                ctx.note_heading_text(&t);
            }
            Event::InlineMath(tex) => out.push_str(&ctx.render_math(&tex, false)),
            Event::DisplayMath(tex) => {
                out.push_str("\n\n");
                out.push_str(&ctx.render_math(&tex, true));
                out.push_str("\n\n");
            }
            Event::SoftBreak => out.push(' '),
            Event::HardBreak => out.push_str(" \\\n"),
            Event::Rule => out.push_str("\n#line(length: 100%)\n\n"),

            _ => {}
        }
    }
    out
}

/// Lightweight conversion helper for unit tests that do not inspect assets or
/// outline metadata.
#[cfg(test)]
fn markdown_to_typst(md: &str, smart: bool) -> String {
    let mut ctx = MdCtx::new(&crate::NoAssets, false);
    markdown_events(md, smart, &mut ctx)
}

/// Convert a Markdown document into a [`PreparedDocument`]. Images are fetched through `resolver`
/// (relative paths resolve against the source file's directory when it is a
/// local-file resolver), and every heading becomes an [`OutlineEntry`] driving
/// per-section overrides. Front matter (title page, table of contents) stays
/// template-owned, so no title is extracted from the body.
pub fn import_markdown(
    md: &str,
    resolver: &dyn AssetResolver,
    options: &ConversionOptions,
) -> PreparedDocument {
    let mut ctx = MdCtx::new(resolver, true);
    let pages = paginate_markdown(md, &options.page_breaks);
    let raw = pages
        .iter()
        .map(|page| markdown_events(page, options.smart_punctuation, &mut ctx))
        .collect::<Vec<_>>()
        .join("\n\n#pagebreak()\n\n");
    let mut outline = ctx.outline.take().unwrap_or_default();
    let mut body = strip_markers(&raw, &mut outline);

    // A document that opens with a heading carries a leading newline, which would
    // push the first heading past offset 0 and fake a "front matter" section.
    // Trim it and shift the recorded offsets to match.
    let shift = body.len() - body.trim_start().len();
    if shift > 0 {
        body = body[shift..].to_string();
        for entry in &mut outline {
            entry.offset = entry.offset.saturating_sub(shift);
        }
    }

    ctx.stats.images_ok = ctx.assets.ok;
    ctx.stats.images_failed = ctx.assets.failed;
    let stats = ctx.stats;
    log::info!(
        "prepared markdown: math {} native / {} image / {} raw, images {} ok / {} failed, {} headings",
        stats.math_native,
        stats.math_image,
        stats.math_raw,
        stats.images_ok,
        stats.images_failed,
        outline.len()
    );
    PreparedDocument {
        body,
        assets: ctx.assets.into_assets(),
        outline,
        title: None,
        stats,
    }
}

fn escape_url(url: &str) -> String {
    url.replace('\\', "\\\\").replace('"', "\\\"")
}

// =============================================================================
// Markdown tables → Typst `#table`
// =============================================================================

/// Accumulates a Markdown table's cells, then renders a Typst `#table`. Cell
/// content is inline-only Typst markup; visual styling (borders, header shading,
/// zebra striping) is applied globally by the template's `#set table` rules.
struct TableBuilder {
    aligns: Vec<Alignment>,
    rows: Vec<Vec<String>>,
    cur_row: Vec<String>,
    cur_cell: String,
    /// Number of leading rows that form the header (wrapped in `table.header`).
    header_rows: usize,
}

impl TableBuilder {
    fn new(aligns: Vec<Alignment>) -> Self {
        Self {
            aligns,
            rows: Vec::new(),
            cur_row: Vec::new(),
            cur_cell: String::new(),
            header_rows: 0,
        }
    }

    /// Feed one parser event, routing inline content into the current cell and
    /// building up the grid from the structural events. Returns `true` if the
    /// event was consumed; only `End(Table)` returns `false`, signalling the
    /// caller to flush and render. Structural row/head starts and any stray
    /// events fall through the catch-all (consumed, no effect).
    fn handle(&mut self, event: &Event, ctx: &mut MdCtx<'_>) -> bool {
        match event {
            Event::End(TagEnd::Table) => return false, // caller flushes and renders
            Event::End(TagEnd::TableHead) => {
                self.finish_row();
                self.header_rows = self.rows.len();
            }
            Event::End(TagEnd::TableRow) => self.finish_row(),
            Event::Start(Tag::TableCell) => self.cur_cell.clear(),
            Event::End(TagEnd::TableCell) => self.finish_cell(),

            // Inline content routed into the current cell.
            Event::Text(t) => self.cur_cell.push_str(&escape_inline(t)),
            Event::Code(t) => {
                self.cur_cell.push('`');
                self.cur_cell.push_str(t);
                self.cur_cell.push('`');
            }
            Event::InlineMath(tex) => self.cur_cell.push_str(&ctx.render_math(tex, false)),
            // A display delimiter in a table cannot create a page-level block;
            // retain display-style glyph layout inside the cell.
            Event::DisplayMath(tex) => self.cur_cell.push_str(&ctx.render_math(tex, true)),
            Event::Start(Tag::Emphasis) | Event::End(TagEnd::Emphasis) => self.cur_cell.push('_'),
            Event::Start(Tag::Strong) | Event::End(TagEnd::Strong) => self.cur_cell.push('*'),
            Event::Start(Tag::Strikethrough) => self.cur_cell.push_str("#strike["),
            Event::End(TagEnd::Strikethrough | TagEnd::Link) => self.cur_cell.push(']'),
            Event::Start(Tag::Link { dest_url, .. }) => {
                let _ = write!(self.cur_cell, "#link(\"{}\")[", escape_url(dest_url));
            }
            Event::SoftBreak | Event::HardBreak => self.cur_cell.push(' '),
            _ => {}
        }
        true
    }

    fn finish_cell(&mut self) {
        let cell = std::mem::take(&mut self.cur_cell);
        self.cur_row.push(cell.trim().to_string());
    }

    fn finish_row(&mut self) {
        if !self.cur_row.is_empty() {
            self.rows.push(std::mem::take(&mut self.cur_row));
        }
    }

    fn render(&self) -> String {
        let columns = self
            .aligns
            .len()
            .max(self.rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1);
        TypstTable {
            columns,
            aligns: self.aligns.iter().map(|a| align_to_typst(*a)).collect(),
            header_rows: self.header_rows,
            // Markdown cells never span; map each to a plain 1×1 cell.
            rows: self
                .rows
                .iter()
                .map(|row| row.iter().map(|c| Cell::new(c.as_str())).collect())
                .collect(),
        }
        .render()
    }
}

fn align_to_typst(a: Alignment) -> Align {
    match a {
        Alignment::Left | Alignment::None => Align::Left,
        Alignment::Center => Align::Center,
        Alignment::Right => Align::Right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoAssets;

    fn options(smart_punctuation: bool) -> ConversionOptions {
        ConversionOptions {
            smart_punctuation,
            page_breaks: Vec::new(),
        }
    }

    #[test]
    fn markdown_table_becomes_typst_table() {
        let md = "\
| Name | Qty |
|:-----|----:|
| Ink  | 3   |
| Paper| 12  |
";
        let out = markdown_to_typst(md, false);
        assert!(out.contains("#table("), "expected a #table call:\n{out}");
        assert!(out.contains("columns: 2"), "two columns expected:\n{out}");
        // Left/right alignment carried from the `:---`/`---:` delimiter row.
        assert!(out.contains("align: (left, right)"), "alignment:\n{out}");
        // Header row is wrapped so the template can style it.
        assert!(out.contains("table.header("), "header wrapper:\n{out}");
        assert!(
            out.contains("[Name]") && out.contains("[Paper]"),
            "cells:\n{out}"
        );
    }

    #[test]
    fn table_cell_brackets_are_escaped() {
        let md = "| A |\n|---|\n| x[y] |\n";
        let out = markdown_to_typst(md, false);
        assert!(out.contains("x\\[y\\]"), "brackets must be escaped:\n{out}");
    }

    #[test]
    fn smart_punctuation_toggles_dashes() {
        let plain = markdown_to_typst("a -- b", false);
        let smart = markdown_to_typst("a -- b", true);
        assert_ne!(plain, smart, "smart punctuation should change the output");
    }

    /// A one-image resolver, like the HTML importer's fixtures.
    struct OneImage;
    impl AssetResolver for OneImage {
        fn fetch(&self, src: &str) -> Option<Vec<u8>> {
            (src == "fig.png").then(|| b"PNGDATA".to_vec())
        }
    }

    #[test]
    fn import_markdown_resolves_relative_image_and_drops_alt() {
        let doc = import_markdown("![a caption](fig.png)\n", &OneImage, &options(false));
        assert_eq!(doc.stats.images_ok, 1);
        assert!(
            doc.body.contains("#box(image(\"img-"),
            "image emitted: {}",
            doc.body
        );
        // The alt text is replaced by the image, not kept alongside it.
        assert!(!doc.body.contains("a caption"), "alt dropped: {}", doc.body);
        assert_eq!(doc.assets.len(), 1);
    }

    #[test]
    fn import_markdown_unresolved_image_keeps_alt() {
        let doc = import_markdown("![missing fig](none.png)\n", &NoAssets, &options(false));
        assert_eq!(doc.stats.images_failed, 1);
        assert_eq!(doc.stats.images_ok, 0);
        assert!(doc.body.contains("missing fig"), "alt kept: {}", doc.body);
    }

    /// Headings become outline entries whose offsets point at their `=` markup,
    /// no title is extracted (front matter stays template-owned), and a
    /// heading-first document has no phantom leading front matter.
    #[test]
    fn import_markdown_records_outline_offsets() {
        let doc = import_markdown(
            "# Intro\n\ntext\n\n## Details\n\nmore\n",
            &NoAssets,
            &options(false),
        );
        assert!(doc.title.is_none(), "no title extracted");
        assert_eq!(doc.outline.len(), 2);
        assert_eq!(
            (doc.outline[0].level, doc.outline[0].title.as_str()),
            (1, "Intro")
        );
        assert_eq!(
            (doc.outline[1].level, doc.outline[1].title.as_str()),
            (2, "Details")
        );
        assert_eq!(doc.outline[0].offset, 0, "no phantom front matter");
        assert!(doc.body[doc.outline[0].offset..].starts_with("= Intro"));
        assert!(doc.body[doc.outline[1].offset..].starts_with("== Details"));
        assert!(!doc.body.contains('\u{E000}'), "markers stripped");
    }

    #[test]
    fn import_markdown_heading_title_ignores_inline_markup() {
        let doc = import_markdown("## The *fast* `path`\n", &NoAssets, &options(false));
        assert_eq!(doc.outline.len(), 1);
        assert_eq!(doc.outline[0].title, "The fast path");
        // The body heading keeps the emphasis/raw markup.
        assert!(
            doc.body.contains("== The _fast_ `path`"),
            "body markup: {}",
            doc.body
        );
    }

    /// Front matter before the first heading is preserved with a non-zero first
    /// offset, so the rail can offer a "front matter" row.
    #[test]
    fn import_markdown_keeps_front_matter_before_first_heading() {
        let doc = import_markdown(
            "A preamble paragraph.\n\n# One\n",
            &NoAssets,
            &options(false),
        );
        assert_eq!(doc.outline.len(), 1);
        assert!(doc.outline[0].offset > 0, "front matter precedes heading");
        assert!(doc.body.starts_with("A preamble paragraph."));
    }

    #[test]
    fn markdown_math_renders_inline_display_table_and_heading() {
        let md = "# Energy $E=mc^2$\n\nInline $f_1$ here.\n\n$$\n\\frac{a}{b}\n$$\n\n| Value |\n|---|\n| $6f$ |\n";
        let doc = import_markdown(md, &NoAssets, &options(false));
        assert_eq!(doc.stats.math_native, 4, "body: {}", doc.body);
        assert_eq!(doc.stats.math_image, 0);
        assert_eq!(doc.stats.math_raw, 0);
        assert_eq!(doc.outline[0].title, "Energy E=mc^2");
        assert!(doc.body.contains("#table("), "table retained: {}", doc.body);
        assert!(doc.body.contains('$'), "native Typst math emitted");
    }

    #[test]
    fn code_escaped_dollars_and_currency_are_not_math() {
        let md = "`$x$` and \\$5; costs $5 and $10.\n\n```tex\n$x$\n```\n";
        let doc = import_markdown(md, &NoAssets, &options(false));
        assert_eq!(doc.stats.math_native, 0, "body: {}", doc.body);
        assert_eq!(doc.stats.math_image, 0);
        assert_eq!(doc.stats.math_raw, 0);
        assert!(
            doc.body.contains("$x$"),
            "code remains literal: {}",
            doc.body
        );
    }

    #[test]
    fn repeated_fallback_math_reuses_one_asset() {
        let tex = r"\operatornamewithlimits{argmax}_{x} f(x)";
        let md = format!("${tex}$ and ${tex}$");
        let doc = import_markdown(&md, &NoAssets, &options(false));
        assert_eq!(doc.stats.math_image, 2);
        assert_eq!(doc.assets.len(), 1, "repeated SVG must be de-duplicated");
    }

    #[test]
    fn inline_and_display_fallbacks_use_distinct_assets() {
        let tex = r"\operatornamewithlimits{argmax}_{x} f(x)";
        let md = format!("${tex}$\n\n$${tex}$$");
        let doc = import_markdown(&md, &NoAssets, &options(false));
        assert_eq!(doc.stats.math_image, 2);
        assert_eq!(doc.assets.len(), 2, "display style changes SVG geometry");
        assert_ne!(doc.assets[0].0, doc.assets[1].0);
    }

    #[test]
    fn page_break_rules_ignore_code_and_display_math() {
        let opts = ConversionOptions {
            smart_punctuation: false,
            page_breaks: vec![
                PageBreakRule::new("-----", BreakPosition::Replace),
                PageBreakRule::new("`BREAK`", BreakPosition::Replace),
                PageBreakRule::new("$BREAK$", BreakPosition::Replace),
            ],
        };
        let md =
            "before\n\n-----\n\nafter\n\n`BREAK`\n\n$BREAK$\n\n```\n-----\n```\n\n$$\n-----\n$$\n";
        let doc = import_markdown(md, &NoAssets, &opts);
        assert_eq!(doc.body.matches("#pagebreak()").count(), 1, "{}", doc.body);
        assert!(doc.body.contains("```\n-----\n```"), "{}", doc.body);
    }

    #[test]
    fn math_cannot_forge_outline_markers() {
        let md = format!("# Safe $x{SECTION_MARK}y$\n");
        let doc = import_markdown(&md, &NoAssets, &options(false));
        assert_eq!(doc.outline[0].title, "Safe xy");
        assert!(!doc.body.contains(SECTION_MARK));
    }
}
