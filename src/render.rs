//! Markdown AST → terminal lines.

use crate::highlight::Highlighter;
use crate::html::{self, Tag, Token};
use crate::image::{Dim, ImageStore, SizeHint, Source};
use crate::page::slugify;
use crate::style::{BLUE, GREEN, MAGENTA, RED, Style, Theme, YELLOW};
use crate::table::{self, Row, TableStyle};
use crate::text::{Align, Inline, Line, Painter, hard_wrap, plain_text, wrap};
use comrak::nodes::{
    AlertType, AstNode, ListDelimType, ListType, NodeList, NodeValue, TableAlignment,
};
use std::collections::HashMap;
use unicode_width::UnicodeWidthStr;

pub struct RenderOptions {
    /// Where prose wraps, margins excluded.
    pub text_width: usize,
    /// How wide a table may grow, margins excluded.
    pub table_width: usize,
    /// How wide an image may grow, margins excluded.
    pub image_width: usize,
    pub margin: usize,
    pub color: bool,
    pub hyperlinks: bool,
    pub show_urls: bool,
    pub table_style: TableStyle,
}

type Node<'a> = &'a AstNode<'a>;

/// The room available at some point in the document. Prose wraps at `text`,
/// while tables may grow to `table` and images to `image`. Nesting (quotes,
/// lists) takes the same number of columns away from all three.
#[derive(Clone, Copy, Debug)]
pub struct Widths {
    pub text: usize,
    pub table: usize,
    pub image: usize,
}

impl Widths {
    fn inset(self, n: usize) -> Widths {
        Widths {
            text: self.text.saturating_sub(n).max(1),
            table: self.table.saturating_sub(n).max(1),
            image: self.image.saturating_sub(n).max(1),
        }
    }

    /// The same width for everything (inside a table cell).
    fn all(n: usize) -> Widths {
        Widths {
            text: n,
            table: n,
            image: n,
        }
    }
}

/// A rendered document.
pub struct Rendered {
    pub lines: Vec<Line>,
    /// Link targets; `LinkSpan::id` indexes this.
    pub links: Vec<String>,
    /// Heading slugs and the line each heading starts on.
    pub anchors: HashMap<String, usize>,
}

pub fn render<'a>(
    root: Node<'a>,
    opts: &RenderOptions,
    images: Option<&mut ImageStore>,
    hl: &Highlighter,
) -> Rendered {
    let mut footnotes = HashMap::new();
    for n in root.descendants() {
        if let NodeValue::FootnoteReference(f) = &n.data.borrow().value {
            footnotes.entry(f.name.clone()).or_insert(f.ix);
        }
    }
    let mut r = Renderer {
        opts,
        painter: Painter::new(opts.color, opts.hyperlinks),
        theme: Theme::ansi(),
        images,
        hl,
        list_depth: 0,
        align_stack: Vec::new(),
        footnotes,
        footnote_rule: false,
        base: Style::new(),
        images_seen: 0,
        slugs: HashMap::new(),
    };
    let widths = Widths {
        text: opts.text_width.max(1),
        table: opts.table_width.max(1),
        image: opts.image_width.max(1),
    };
    let body = r.blocks(root, widths, false);
    let margin = " ".repeat(opts.margin);
    let mut out = vec![Line::blank()];
    for mut l in body {
        if l.width > 0 || !l.images.is_empty() {
            l.prepend(&margin, opts.margin);
        }
        out.push(l);
    }
    out.push(Line::blank());
    let mut anchors = HashMap::new();
    for (i, l) in out.iter().enumerate() {
        if let Some(a) = &l.anchor {
            anchors.entry(a.clone()).or_insert(i);
        }
    }
    Rendered {
        lines: out,
        links: r.painter.into_links(),
        anchors,
    }
}

/// The text of a node, without any styling.
fn node_text<'a>(node: Node<'a>) -> String {
    let mut s = String::new();
    for n in node.descendants() {
        match &n.data.borrow().value {
            NodeValue::Text(t) => s.push_str(t),
            NodeValue::Code(c) => s.push_str(&c.literal),
            NodeValue::SoftBreak | NodeValue::LineBreak => s.push(' '),
            _ => {}
        }
    }
    s
}

struct Renderer<'r> {
    opts: &'r RenderOptions,
    painter: Painter,
    theme: Theme,
    images: Option<&'r mut ImageStore>,
    hl: &'r Highlighter,
    list_depth: usize,
    /// Open HTML block elements and whether each one centers its content.
    align_stack: Vec<(String, bool)>,
    footnotes: HashMap<String, u32>,
    footnote_rule: bool,
    /// Base style for paragraphs (used for description terms).
    base: Style,
    images_seen: usize,
    /// How often each heading slug has been used, to number duplicates.
    slugs: HashMap<String, usize>,
}

impl<'r> Renderer<'r> {
    fn centered(&self) -> bool {
        self.align_stack.iter().any(|(_, c)| *c)
    }

    /// Render the block children of `parent`, a blank line between each.
    fn blocks<'a>(&mut self, parent: Node<'a>, w: Widths, tight: bool) -> Vec<Line> {
        let mut out: Vec<Line> = Vec::new();
        for child in parent.children() {
            let is_html = matches!(child.data.borrow().value, NodeValue::HtmlBlock(_));
            let mut lines = self.block(child, w, tight);
            if lines.is_empty() {
                continue;
            }
            if !is_html && self.centered() {
                for l in &mut lines {
                    l.center(w.text);
                }
            }
            if !out.is_empty() && !tight {
                out.push(Line::blank());
            }
            out.extend(lines);
        }
        out
    }

    fn block<'a>(&mut self, node: Node<'a>, w: Widths, tight: bool) -> Vec<Line> {
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Document => self.blocks(node, w, false),
            NodeValue::FrontMatter(_) => Vec::new(),
            NodeValue::Paragraph => {
                let inl = self.inlines(node, self.base, w);
                if is_blank(&inl) {
                    Vec::new()
                } else {
                    wrap(&inl, w.text, &self.painter)
                }
            }
            NodeValue::Heading(h) => self.heading(node, h.level as usize, w),
            NodeValue::ThematicBreak(_) => {
                vec![self.painter.styled(&"─".repeat(w.text), self.theme.rule)]
            }
            NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => self.quote(node, w, None),
            NodeValue::Alert(a) => {
                let title = a
                    .title
                    .clone()
                    .unwrap_or_else(|| a.alert_type.default_title().to_string());
                self.quote(node, w, Some((a.alert_type, title)))
            }
            NodeValue::List(l) => self.list(node, &l, w),
            NodeValue::Item(_) | NodeValue::TaskItem(_) => self.blocks(node, w, tight),
            NodeValue::CodeBlock(cb) => self.code_block(&cb.info, &cb.literal, w.text),
            NodeValue::MathBlock(m) => self.code_block("", &m.literal, w.text),
            NodeValue::HtmlBlock(h) => self.html_block(&h.literal, w),
            NodeValue::Table(t) => self.table(node, &t.alignments, w),
            NodeValue::FootnoteDefinition(f) => self.footnote(node, &f.name, w),
            NodeValue::DescriptionList => self.description_list(node, w),
            _ => self.blocks(node, w, tight),
        }
    }

    fn heading<'a>(&mut self, node: Node<'a>, level: usize, w: Widths) -> Vec<Line> {
        let mut lines = self.heading_lines(node, level, w);
        // Number repeated headings the way GitHub does: intro, intro-1, …
        let base = slugify(&node_text(node));
        let seen = self.slugs.entry(base.clone()).or_insert(0);
        let slug = if *seen == 0 {
            base
        } else {
            format!("{base}-{seen}")
        };
        *seen += 1;
        if let Some(first) = lines.first_mut() {
            first.anchor = Some(slug);
        }
        lines
    }

    fn heading_lines<'a>(&mut self, node: Node<'a>, level: usize, w: Widths) -> Vec<Line> {
        let style = match level {
            1 => self.theme.h1,
            6 => self.theme.h6,
            _ => self.theme.heading,
        };
        if self.opts.color && level == 1 {
            // A colored bar with one space of padding on either side.
            let inner = w.inset(2);
            let inl = self.inlines(node, style, inner);
            let pad = self.painter.styled(" ", style);
            return wrap(&inl, inner.text, &self.painter)
                .into_iter()
                .map(|l| {
                    let mut out = pad.clone();
                    out.append(&l);
                    out.append(&pad);
                    out
                })
                .collect();
        }
        let marker = format!("{} ", "#".repeat(level));
        let mw = marker.len();
        let inner = w.inset(mw);
        let inl = self.inlines(node, style, inner);
        let marker = self.painter.styled(&marker, self.theme.heading_marker);
        let mut lines = wrap(&inl, inner.text, &self.painter);
        for (i, l) in lines.iter_mut().enumerate() {
            if i == 0 {
                l.prepend(&marker.text, mw);
            } else {
                l.prepend(&" ".repeat(mw), mw);
            }
        }
        lines
    }

    fn quote<'a>(
        &mut self,
        node: Node<'a>,
        w: Widths,
        alert: Option<(AlertType, String)>,
    ) -> Vec<Line> {
        let inner = w.inset(2);
        let mut lines = Vec::new();
        let bar_style = match &alert {
            Some((kind, title)) => {
                let color = match kind {
                    AlertType::Tip => GREEN,
                    AlertType::Important => MAGENTA,
                    AlertType::Warning => YELLOW,
                    AlertType::Caution => RED,
                    _ => BLUE, // Note
                };
                let st = Style::new().fg(color);
                lines.push(self.painter.styled(title, st.bold()));
                st
            }
            None => self.theme.quote_bar,
        };
        lines.extend(self.blocks(node, inner, false));
        let bar = self.painter.styled("│ ", bar_style);
        let bare = self.painter.styled("│", bar_style);
        for l in &mut lines {
            if l.width == 0 && l.images.is_empty() {
                *l = bare.clone();
            } else {
                l.prepend(&bar.text, 2);
            }
        }
        lines
    }

    fn list<'a>(&mut self, node: Node<'a>, list: &NodeList, w: Widths) -> Vec<Line> {
        let items: Vec<Node<'a>> = node.children().collect();
        let bullets = ["•", "◦", "▪", "▫"];
        let depth = self.list_depth;
        let ordered = list.list_type == ListType::Ordered;
        let delim = if list.delimiter == ListDelimType::Paren {
            ")"
        } else {
            "."
        };
        let num_w = if ordered {
            format!("{}", list.start + items.len().saturating_sub(1)).len()
        } else {
            0
        };

        // Each marker is a list of (text, style) pieces plus its width.
        let markers: Vec<(Vec<(String, Style)>, usize)> = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let task = match &item.data.borrow().value {
                    NodeValue::TaskItem(t) => Some(t.symbol.is_some()),
                    _ => None,
                };
                let mut pieces = Vec::new();
                if ordered {
                    pieces.push((
                        format!("{:>num_w$}{delim}", list.start + i),
                        self.theme.bullet,
                    ));
                } else if task.is_none() {
                    pieces.push((
                        bullets[depth % bullets.len()].to_string(),
                        self.theme.bullet,
                    ));
                }
                if let Some(done) = task {
                    if !pieces.is_empty() {
                        pieces.push((" ".into(), Style::new()));
                    }
                    if done {
                        pieces.push(("[✓]".into(), self.theme.task_done));
                    } else {
                        pieces.push(("[ ]".into(), self.theme.task_todo));
                    }
                }
                let w = pieces.iter().map(|(s, _)| s.width()).sum();
                (pieces, w)
            })
            .collect();
        let marker_w = markers.iter().map(|m| m.1).max().unwrap_or(1) + 1;
        let inner = w.inset(marker_w);

        self.list_depth += 1;
        let mut out = Vec::new();
        for (i, (item, (pieces, w))) in items.iter().zip(&markers).enumerate() {
            if i > 0 && !list.tight {
                out.push(Line::blank());
            }
            let mut lines = self.blocks(item, inner, list.tight);
            if lines.is_empty() {
                lines.push(Line::blank());
            }
            let refs: Vec<(&str, Style)> = pieces.iter().map(|(s, st)| (s.as_str(), *st)).collect();
            let mut marker = self.painter.paint(&refs);
            // Ordered markers are right-aligned already; pad after the marker.
            marker.pad_to(marker_w.max(*w + 1));
            for (k, mut l) in lines.into_iter().enumerate() {
                if k == 0 {
                    l.prepend(&marker.text, marker_w);
                } else if l.width > 0 || !l.images.is_empty() {
                    l.prepend(&" ".repeat(marker_w), marker_w);
                }
                out.push(l);
            }
        }
        self.list_depth -= 1;
        out
    }

    fn code_block(&mut self, info: &str, literal: &str, width: usize) -> Vec<Line> {
        let indent = 2;
        let inner = width.saturating_sub(indent).max(1);
        let code = expand_tabs(literal.trim_end_matches('\n'));
        let lang = info
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or("");
        let spans: Vec<Vec<(String, Style)>> = self
            .opts
            .color
            .then(|| self.hl.highlight(&code, lang))
            .flatten()
            .unwrap_or_else(|| {
                code.lines()
                    .map(|l| vec![(l.to_string(), Style::new())])
                    .collect()
            });
        let pad = " ".repeat(indent);
        let mut out = Vec::new();
        for line in spans {
            for mut l in hard_wrap(&line, inner, &self.painter) {
                if l.width > 0 {
                    l.prepend(&pad, indent);
                }
                out.push(l);
            }
        }
        if out.is_empty() {
            out.push(Line::blank());
        }
        out
    }

    fn table<'a>(&mut self, node: Node<'a>, aligns: &[TableAlignment], w: Widths) -> Vec<Line> {
        let width = w.table;
        let n = aligns.len().max(1);
        let style = self.opts.table_style;
        let cell_max = Widths::all((width.saturating_sub(table::overhead(n, style)) / n).max(1));
        let mut rows = Vec::new();
        for row in node.children() {
            let header = matches!(&row.data.borrow().value, NodeValue::TableRow(r) if r.header);
            let base = if header {
                self.theme.table_header
            } else {
                Style::new()
            };
            let cells = row
                .children()
                .map(|c| self.inlines(c, base, cell_max))
                .collect();
            rows.push(Row { header, cells });
        }
        let aligns: Vec<Align> = aligns
            .iter()
            .map(|a| match a {
                TableAlignment::Center => Align::Center,
                TableAlignment::Right => Align::Right,
                _ => Align::Left,
            })
            .collect();
        table::render(
            &rows,
            &aligns,
            width,
            style,
            &self.painter,
            self.theme.table_border,
        )
    }

    fn footnote<'a>(&mut self, node: Node<'a>, name: &str, w: Widths) -> Vec<Line> {
        let label = match self.footnotes.get(name) {
            Some(ix) => format!("[{ix}]"),
            None => format!("[{name}]"),
        };
        let lw = label.width() + 1;
        let label = self.painter.styled(&label, self.theme.footnote);
        let mut out = Vec::new();
        if !self.footnote_rule {
            self.footnote_rule = true;
            out.push(
                self.painter
                    .styled(&"─".repeat(w.text.min(24)), self.theme.rule),
            );
        }
        let mut lines = self.blocks(node, w.inset(lw), false);
        if lines.is_empty() {
            lines.push(Line::blank());
        }
        for (i, mut l) in lines.into_iter().enumerate() {
            if i == 0 {
                l.prepend(" ", 1);
                l.prepend(&label.text, lw - 1);
            } else if l.width > 0 {
                l.prepend(&" ".repeat(lw), lw);
            }
            out.push(l);
        }
        out
    }

    fn description_list<'a>(&mut self, node: Node<'a>, w: Widths) -> Vec<Line> {
        let mut out = Vec::new();
        for item in node.children() {
            if !out.is_empty() {
                out.push(Line::blank());
            }
            for part in item.children() {
                let is_term = matches!(part.data.borrow().value, NodeValue::DescriptionTerm);
                if is_term {
                    let saved = std::mem::replace(&mut self.base, self.theme.term);
                    out.extend(self.blocks(part, w, true));
                    self.base = saved;
                } else {
                    for mut l in self.blocks(part, w.inset(4), false) {
                        if l.width > 0 {
                            l.prepend("    ", 4);
                        }
                        out.push(l);
                    }
                }
            }
        }
        out
    }

    // -----------------------------------------------------------------------
    // HTML blocks

    fn html_block(&mut self, literal: &str, w: Widths) -> Vec<Line> {
        let mut paras: Vec<(Vec<Inline>, bool)> = Vec::new();
        let mut rules = Vec::new();
        let mut cur: Vec<Inline> = Vec::new();
        let mut styles: Vec<(String, Style)> = Vec::new();

        fn flush(paras: &mut Vec<(Vec<Inline>, bool)>, cur: &mut Vec<Inline>, centered: bool) {
            if !is_blank(cur) {
                paras.push((std::mem::take(cur), centered));
            }
            cur.clear();
        }

        for tok in html::tokenize(literal) {
            let style = styles.last().map(|s| s.1).unwrap_or(self.base);
            match tok {
                Token::Comment => {}
                Token::Text(t) => cur.push(Inline::Text(html::decode_entities(t), style)),
                Token::Svg(svg) => self.push_image(
                    Source::InlineSvg(svg),
                    SizeHint::default(),
                    "svg",
                    None,
                    style,
                    w,
                    &mut cur,
                ),
                Token::Tag(tag) => match tag.name.as_str() {
                    "img" | "br" | "a" | "b" | "strong" | "i" | "em" | "cite" | "u" | "ins"
                    | "s" | "del" | "strike" | "code" | "tt" | "samp" | "kbd" | "mark" | "var"
                    | "span" | "sub" | "sup" | "small" | "big" | "font" => {
                        self.inline_tag(&tag, style, &mut styles, w, &mut cur)
                    }
                    "hr" => {
                        flush(&mut paras, &mut cur, self.centered());
                        rules.push(paras.len());
                        paras.push((Vec::new(), false));
                    }
                    name if html::is_block_tag(name) => {
                        flush(&mut paras, &mut cur, self.centered());
                        if tag.closing {
                            if let Some(p) = self.align_stack.iter().rposition(|(n, _)| n == name) {
                                self.align_stack.truncate(p);
                            }
                            if let Some(p) = styles.iter().rposition(|(n, _)| n == name) {
                                styles.truncate(p);
                            }
                        } else if !tag.self_closing {
                            if name == "p" && self.align_stack.last().is_some_and(|(n, _)| n == "p")
                            {
                                self.align_stack.pop();
                            }
                            self.align_stack.push((name.to_string(), tag.centers()));
                            let block_style = match name {
                                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(self.theme.heading),
                                "summary" | "dt" | "th" => Some(Style::new().bold()),
                                _ => None,
                            };
                            if let Some(bs) = block_style {
                                styles.push((name.to_string(), style.patch(bs)));
                            }
                            match name {
                                "summary" => cur.push(Inline::Text("▸ ".into(), style)),
                                "li" => cur.push(Inline::Text("• ".into(), style)),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                },
            }
        }
        flush(&mut paras, &mut cur, self.centered());

        let mut out = Vec::new();
        for (i, (inl, centered)) in paras.iter().enumerate() {
            if !out.is_empty() {
                out.push(Line::blank());
            }
            if rules.contains(&i) {
                out.push(self.painter.styled(&"─".repeat(w.text), self.theme.rule));
                continue;
            }
            for mut l in wrap(inl, w.text, &self.painter) {
                if *centered {
                    l.center(w.text);
                }
                out.push(l);
            }
        }
        out
    }

    /// Handle an inline HTML tag, updating the style stack.
    fn inline_tag(
        &mut self,
        tag: &Tag,
        style: Style,
        styles: &mut Vec<(String, Style)>,
        w: Widths,
        out: &mut Vec<Inline>,
    ) {
        let name = tag.name.as_str();
        match name {
            "br" => out.push(Inline::Break),
            "img" if !tag.closing => {
                let Some(src) = tag.attr("src").or_else(|| tag.attr("data-src")) else {
                    return;
                };
                let hint = SizeHint {
                    width: tag.attr("width").and_then(Dim::parse),
                    height: tag.attr("height").and_then(Dim::parse),
                };
                let alt = tag.attr("alt").or(tag.attr("title")).unwrap_or("");
                self.push_image(Source::Url(src), hint, alt, Some(src), style, w, out);
            }
            _ if tag.closing => {
                if let Some(p) = styles.iter().rposition(|(n, _)| n == name) {
                    styles.truncate(p);
                }
            }
            _ if tag.self_closing => {}
            _ => {
                let add = match name {
                    "b" | "strong" => Style::new().bold(),
                    "i" | "em" | "cite" | "var" => Style::new().italic(),
                    "u" | "ins" => Style::new().underline(),
                    "s" | "del" | "strike" => Style::new().strike(),
                    "code" | "tt" | "samp" => self.theme.code,
                    "kbd" => self.theme.kbd,
                    "mark" => self.theme.highlight,
                    "a" => match tag.attr("href") {
                        Some(href) => self.theme.link_text.link(self.painter.add_link(href)),
                        None => Style::new(),
                    },
                    _ => Style::new(),
                };
                styles.push((name.to_string(), style.patch(add)));
            }
        }
    }

    // -----------------------------------------------------------------------
    // Inline content

    fn inlines<'a>(&mut self, node: Node<'a>, base: Style, w: Widths) -> Vec<Inline> {
        let mut out = Vec::new();
        self.collect(node, base, w, &mut out);
        out
    }

    fn collect<'a>(&mut self, node: Node<'a>, base: Style, w: Widths, out: &mut Vec<Inline>) {
        // Inline HTML arrives one tag per node, so formatting tags apply to
        // the siblings that follow them.
        let mut styles: Vec<(String, Style)> = Vec::new();
        // An inline <svg> spread over several nodes, and its nesting depth.
        let mut svg: Option<(String, usize)> = None;

        for child in node.children() {
            let style = styles.last().map(|s| s.1).unwrap_or(base);
            let data = child.data.borrow();

            if let Some((buf, depth)) = svg.as_mut() {
                match &data.value {
                    NodeValue::HtmlInline(h) => {
                        let lower = h.to_ascii_lowercase();
                        *depth += lower.matches("<svg").count();
                        *depth = depth.saturating_sub(lower.matches("</svg").count());
                        buf.push_str(h);
                    }
                    NodeValue::Text(t) => buf.push_str(&escape_xml(t)),
                    NodeValue::SoftBreak | NodeValue::LineBreak => buf.push('\n'),
                    _ => {}
                }
                if *depth == 0 {
                    let (s, _) = svg.take().unwrap();
                    self.push_image(
                        Source::InlineSvg(&s),
                        SizeHint::default(),
                        "svg",
                        None,
                        style,
                        w,
                        out,
                    );
                }
                continue;
            }

            match &data.value {
                NodeValue::Text(t) => out.push(Inline::Text(t.to_string(), style)),
                NodeValue::SoftBreak => out.push(Inline::Text(" ".into(), style)),
                NodeValue::LineBreak => out.push(Inline::Break),
                NodeValue::Code(c) => out.push(Inline::Text(
                    c.literal.clone(),
                    style.patch(self.theme.code),
                )),
                NodeValue::Emph(_) => {
                    self.collect(child, style.patch(Style::new().italic()), w, out)
                }
                NodeValue::Strong(_) => {
                    self.collect(child, style.patch(Style::new().bold()), w, out)
                }
                NodeValue::Strikethrough(_) => {
                    self.collect(child, style.patch(Style::new().strike()), w, out)
                }
                NodeValue::Underline | NodeValue::Insert => {
                    self.collect(child, style.patch(Style::new().underline()), w, out)
                }
                NodeValue::Highlight => {
                    self.collect(child, style.patch(self.theme.highlight), w, out)
                }
                NodeValue::SpoileredText => {
                    self.collect(child, style.patch(Style::new().dim()), w, out)
                }
                NodeValue::Link(l) => {
                    let url = l.url.clone();
                    self.link(child, &url, style, w, out);
                }
                NodeValue::WikiLink(l) => {
                    let url = l.url.clone();
                    self.link(child, &url, style, w, out);
                }
                NodeValue::Image(l) => {
                    let url = l.url.clone();
                    let mut alt = Vec::new();
                    self.collect(child, style, w, &mut alt);
                    let alt = plain_text(&alt);
                    self.push_image(
                        Source::Url(&url),
                        SizeHint::default(),
                        &alt,
                        Some(&url),
                        style,
                        w,
                        out,
                    );
                }
                NodeValue::FootnoteReference(f) => out.push(Inline::Text(
                    format!("[{}]", f.ix),
                    style.patch(self.theme.footnote),
                )),
                NodeValue::Math(m) => out.push(Inline::Text(
                    m.literal.clone(),
                    style.patch(self.theme.math),
                )),
                NodeValue::Raw(s) => out.push(Inline::Text(s.clone(), style)),
                NodeValue::EscapedTag(s) => out.push(Inline::Text(s.to_string(), style)),
                NodeValue::CommentInline(_) => {}
                NodeValue::HtmlInline(h) => {
                    for tok in html::tokenize(h) {
                        let style = styles.last().map(|s| s.1).unwrap_or(base);
                        match tok {
                            Token::Svg(s)
                                if s.to_ascii_lowercase().trim_end().ends_with("</svg>") =>
                            {
                                self.push_image(
                                    Source::InlineSvg(s),
                                    SizeHint::default(),
                                    "svg",
                                    None,
                                    style,
                                    w,
                                    out,
                                )
                            }
                            Token::Svg(s) => svg = Some((s.to_string(), 1)),
                            Token::Tag(tag) => self.inline_tag(&tag, style, &mut styles, w, out),
                            Token::Text(t) => {
                                out.push(Inline::Text(html::decode_entities(t), style))
                            }
                            Token::Comment => {}
                        }
                    }
                }
                _ => self.collect(child, style, w, out),
            }
        }
    }

    fn link<'a>(
        &mut self,
        node: Node<'a>,
        url: &str,
        style: Style,
        w: Widths,
        out: &mut Vec<Inline>,
    ) {
        let id = self.painter.add_link(url);
        let start = out.len();
        let seen = self.images_seen;
        self.collect(node, style.patch(self.theme.link_text).link(id), w, out);
        let text = plain_text(&out[start..]);
        if self.opts.show_urls && self.images_seen == seen && shows_url(url, &text) {
            out.push(Inline::Text(" ".into(), style));
            out.push(Inline::Text(
                url.to_string(),
                style.patch(self.theme.link_url).link(id),
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_image(
        &mut self,
        src: Source,
        hint: SizeHint,
        alt: &str,
        url: Option<&str>,
        style: Style,
        w: Widths,
        out: &mut Vec<Inline>,
    ) {
        self.images_seen += 1;
        if let Some(store) = self.images.as_deref_mut()
            && let Some(atom) = store.get(src, hint, w.image, w.text)
        {
            out.push(Inline::Image(atom, style));
            return;
        }
        let link = Style::new().link(style.link);
        out.push(Inline::Text(
            "Image: ".into(),
            self.theme.image_label.patch(link),
        ));
        let alt = if alt.trim().is_empty() {
            "image"
        } else {
            alt.trim()
        };
        out.push(Inline::Text(
            alt.to_string(),
            self.theme.image_alt.patch(link),
        ));
        if let Some(u) = url.filter(|u| !u.starts_with("data:") && style.link.is_none()) {
            out.push(Inline::Text(" → ".into(), self.theme.image_label));
            out.push(Inline::Text(u.to_string(), self.theme.link_url));
        }
    }
}

/// Should a link's URL be printed after its text?
fn shows_url(url: &str, text: &str) -> bool {
    if url.is_empty() || url.starts_with('#') {
        return false;
    }
    let text = text.trim();
    let bare = |s: &str| {
        let s = s.trim_end_matches('/');
        ["mailto:", "https://", "http://"]
            .iter()
            .fold(s, |s, p| s.strip_prefix(p).unwrap_or(s))
            .to_string()
    };
    bare(url) != bare(text)
}

fn is_blank(inl: &[Inline]) -> bool {
    inl.iter().all(|i| match i {
        Inline::Text(t, _) => t.trim().is_empty(),
        Inline::Break => true,
        Inline::Image(..) => false,
    })
}

fn expand_tabs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut col = 0;
        for c in line.chars() {
            if c == '\t' {
                let n = 4 - col % 4;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
            } else {
                out.push(c);
                col += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            }
        }
    }
    out
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::strip_ansi;

    fn render_md(md: &str, width: usize) -> Vec<String> {
        render_md_with(md, width, width)
    }

    fn render_md_with(md: &str, width: usize, table_width: usize) -> Vec<String> {
        let arena = comrak::Arena::new();
        let root = comrak::parse_document(&arena, md, &crate::comrak_options());
        let opts = RenderOptions {
            text_width: width,
            table_width,
            image_width: width,
            margin: 0,
            color: false,
            hyperlinks: false,
            show_urls: true,
            table_style: TableStyle::Rounded,
        };
        let hl = Highlighter::new();
        render(root, &opts, None, &hl)
            .lines
            .iter()
            .map(|l| strip_ansi(&l.text).trim_end().to_string())
            .collect()
    }

    #[test]
    fn headings_paragraphs_lists() {
        let out = render_md(
            "# Title\n\nSome *text* here.\n\n- one\n- two\n  - nested\n\n1. a\n2. b\n",
            40,
        );
        assert_eq!(
            out,
            vec![
                "",
                "# Title",
                "",
                "Some text here.",
                "",
                "• one",
                "• two",
                "  ◦ nested",
                "",
                "1. a",
                "2. b",
                ""
            ]
        );
    }

    #[test]
    fn quotes_alerts_tasks_links() {
        let out = render_md(
            "> [!NOTE]\n> Careful.\n\n- [x] done\n- [ ] todo\n\n[site](https://example.com) and <https://x.org>\n",
            60,
        );
        assert_eq!(
            out,
            vec![
                "",
                "│ Note",
                "│ Careful.",
                "",
                "[✓] done",
                "[ ] todo",
                "",
                "site https://example.com and https://x.org",
                ""
            ]
        );
    }

    #[test]
    fn table_with_br_in_cells() {
        let out = render_md("| a | b |\n|---|:-:|\n| x<br>y | z |\n", 40);
        assert_eq!(out[1], "╭───┬───╮");
        assert_eq!(out[2], "│ a │ b │");
        assert_eq!(out[4], "│ x │ z │");
        assert_eq!(out[5], "│ y │   │");
    }

    #[test]
    fn tables_have_their_own_width() {
        let md = "Some prose that is long enough to wrap at twenty columns.\n\n\
                  | a | b |\n|---|---|\n| one two three four five | six seven eight nine ten eleven |\n\n\
                  - | x | y |\n  |---|---|\n  | one two three four five | six seven eight nine ten |\n";
        let out = render_md_with(md, 20, 50);
        assert!(
            out[1..4].iter().all(|l| l.chars().count() <= 20),
            "{out:#?}"
        );
        // The table grows past the prose width and wraps within 50 columns.
        let table: Vec<&String> = out[5..11].iter().collect();
        assert!(table.iter().all(|l| l.chars().count() == 50), "{table:#?}");
        assert_eq!(out[8], "│ one two three four │ six seven eight nine ten  │");
        assert_eq!(out[9], "│ five               │ eleven                    │");
        // Nested tables lose the list marker's columns from their width.
        assert!(out[12..].iter().all(|l| l.chars().count() <= 50));
        assert!(out[12].starts_with("• ╭"), "{out:#?}");
    }

    #[test]
    fn anchors_and_link_positions() {
        let arena = comrak::Arena::new();
        let md = "# Intro\n\n## Intro\n\nSee [the guide](docs/guide.md#setup).\n";
        let root = comrak::parse_document(&arena, md, &crate::comrak_options());
        let opts = RenderOptions {
            text_width: 40,
            table_width: 40,
            image_width: 40,
            margin: 2,
            color: false,
            hyperlinks: false,
            show_urls: false,
            table_style: TableStyle::Rounded,
        };
        let r = render(root, &opts, None, &Highlighter::new());
        assert_eq!(r.anchors["intro"], 1);
        assert_eq!(r.anchors["intro-1"], 3);
        assert_eq!(r.links, vec!["docs/guide.md#setup".to_string()]);
        // "  See the guide." — the link covers "the guide", after the margin.
        let spans = &r.lines[5].links;
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].start, spans[0].end), (6, 15));
    }

    #[test]
    fn html_blocks() {
        let out = render_md(
            "<p align=\"center\">\n  <b>Hello</b> &amp; welcome\n</p>\n\ntext\n",
            21,
        );
        assert_eq!(out[1], "   Hello & welcome");
        assert_eq!(out[3], "text");
    }

    #[test]
    fn missing_images_fall_back_to_text() {
        let out = render_md("![logo](nope.svg)\n", 60);
        assert_eq!(out[1], "Image: logo → nope.svg");
    }
}
