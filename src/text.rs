//! Styled inline text, word wrapping and rendered output lines.

use crate::style::Style;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// One rendered row of output: an already-painted string (SGR/OSC 8
/// included), its display width, and any image cells that sit on it.
#[derive(Clone, Debug, Default)]
pub struct Line {
    pub text: String,
    pub width: usize,
    pub images: Vec<ImgCell>,
    /// Columns covered by links, so the pager can find what was clicked.
    pub links: Vec<LinkSpan>,
    /// The slug of the heading that starts on this line, for `#anchor` links.
    pub anchor: Option<String>,
}

/// Columns `start..end` of a line belong to link `id` (an index into the
/// painter's link table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub id: u32,
    pub start: usize,
    pub end: usize,
}

/// Marks that row `row` of image `id` is drawn on a line, starting at `col`.
#[derive(Clone, Copy, Debug)]
pub struct ImgCell {
    pub id: usize,
    pub col: usize,
    pub row: usize,
}

impl Line {
    pub fn blank() -> Line {
        Line::default()
    }

    pub fn raw(text: String, width: usize) -> Line {
        Line {
            text,
            width,
            ..Line::default()
        }
    }

    pub fn spaces(n: usize) -> Line {
        Line::raw(" ".repeat(n), n)
    }

    /// Put `prefix` (painted, `width` columns wide) in front of the line.
    pub fn prepend(&mut self, prefix: &str, width: usize) {
        self.text.insert_str(0, prefix);
        self.width += width;
        for img in &mut self.images {
            img.col += width;
        }
        for link in &mut self.links {
            link.start += width;
            link.end += width;
        }
    }

    /// Append another line to the right of this one.
    pub fn append(&mut self, other: &Line) {
        for img in &other.images {
            self.images.push(ImgCell {
                col: img.col + self.width,
                ..*img
            });
        }
        for link in &other.links {
            self.links.push(LinkSpan {
                id: link.id,
                start: link.start + self.width,
                end: link.end + self.width,
            });
        }
        if self.anchor.is_none() {
            self.anchor.clone_from(&other.anchor);
        }
        self.text.push_str(&other.text);
        self.width += other.width;
    }

    pub fn pad_to(&mut self, width: usize) {
        if self.width < width {
            let n = width - self.width;
            self.text.extend(std::iter::repeat_n(' ', n));
            self.width = width;
        }
    }

    /// Center within `width` columns without padding the right-hand side.
    pub fn center(&mut self, width: usize) {
        let left = width.saturating_sub(self.width) / 2;
        if left > 0 && (self.width > 0 || !self.images.is_empty()) {
            self.prepend(&" ".repeat(left), left);
        }
    }

    pub fn align(&mut self, width: usize, align: Align) {
        let free = width.saturating_sub(self.width);
        let left = match align {
            Align::Left => 0,
            Align::Center => free / 2,
            Align::Right => free,
        };
        if left > 0 {
            self.prepend(&" ".repeat(left), left);
        }
        self.pad_to(width);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// An image that has been sized to a whole number of terminal cells.
#[derive(Clone, Copy, Debug)]
pub struct ImageAtom {
    pub id: usize,
    pub cols: usize,
    pub rows: usize,
}

/// Inline content of a paragraph, heading or table cell.
#[derive(Clone, Debug)]
pub enum Inline {
    Text(String, Style),
    Break,
    Image(ImageAtom, Style),
}

/// Turns styled text into painted strings. Holds the hyperlink table so that
/// styles can stay `Copy`.
pub struct Painter {
    pub color: bool,
    pub hyperlinks: bool,
    links: Vec<String>,
}

/// Does `url` start with a scheme (`https:`, `mailto:`, …)?
pub fn has_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

impl Painter {
    pub fn new(color: bool, hyperlinks: bool) -> Painter {
        Painter {
            color,
            hyperlinks: color && hyperlinks,
            links: Vec::new(),
        }
    }

    /// Register a link target. Every link gets an id so the pager can follow
    /// it; only absolute URLs are also sent to the terminal as OSC 8.
    pub fn add_link(&mut self, url: &str) -> Option<u32> {
        if url.trim().is_empty() {
            return None;
        }
        self.links.push(url.to_string());
        Some(self.links.len() as u32 - 1)
    }

    pub fn into_links(self) -> Vec<String> {
        self.links
    }

    fn osc8(&self, id: Option<u32>) -> Option<&str> {
        let url = self.links.get(id? as usize)?;
        (self.hyperlinks && has_scheme(url)).then_some(url.as_str())
    }

    pub fn paint(&self, pieces: &[(&str, Style)]) -> Line {
        let mut out = String::new();
        let mut width = 0;
        let mut cur = Style::new();
        let mut cur_osc: Option<&str> = None;
        let mut links: Vec<LinkSpan> = Vec::new();
        for (text, style) in pieces {
            if text.is_empty() {
                continue;
            }
            if self.color {
                let osc = self.osc8(style.link);
                if osc != cur_osc {
                    if cur_osc.is_some() {
                        out.push_str("\x1b]8;;\x1b\\");
                    }
                    if let Some(url) = osc {
                        out.push_str("\x1b]8;;");
                        out.push_str(url);
                        out.push_str("\x1b\\");
                    }
                    cur_osc = osc;
                }
                if style.visual() != cur.visual() {
                    out.push_str(&style.sgr());
                    cur = *style;
                }
            }
            out.push_str(text);
            let w = text.width();
            if let Some(id) = style.link {
                match links.last_mut() {
                    Some(l) if l.id == id && l.end == width => l.end += w,
                    _ => links.push(LinkSpan {
                        id,
                        start: width,
                        end: width + w,
                    }),
                }
            }
            width += w;
        }
        if self.color {
            if !cur.is_plain() {
                out.push_str("\x1b[0m");
            }
            if cur_osc.is_some() {
                out.push_str("\x1b]8;;\x1b\\");
            }
        }
        let mut line = Line::raw(out, width);
        line.links = links;
        line
    }

    pub fn styled(&self, text: &str, style: Style) -> Line {
        self.paint(&[(text, style)])
    }
}

// ---------------------------------------------------------------------------
// Tokenizing and wrapping

#[derive(Clone, Debug)]
enum Tok {
    /// A run of text with no break opportunity inside it, possibly made of
    /// several differently styled pieces ("**bold**ness").
    Word(Vec<(String, Style)>, usize),
    Space(Style),
    Break,
    Image(ImageAtom, Style),
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn tokenize(inlines: &[Inline]) -> Vec<Tok> {
    let mut toks: Vec<Tok> = Vec::new();
    let mut word: Vec<(String, Style)> = Vec::new();
    let mut ww = 0usize;

    fn flush(toks: &mut Vec<Tok>, word: &mut Vec<(String, Style)>, ww: &mut usize) {
        if !word.is_empty() {
            toks.push(Tok::Word(std::mem::take(word), *ww));
            *ww = 0;
        }
    }
    fn push_char(word: &mut Vec<(String, Style)>, c: char, st: Style) {
        match word.last_mut() {
            Some((s, ls)) if *ls == st => s.push(c),
            _ => word.push((c.to_string(), st)),
        }
    }

    for item in inlines {
        match item {
            Inline::Text(s, st) => {
                for c in s.chars() {
                    if is_space(c) {
                        flush(&mut toks, &mut word, &mut ww);
                        if !matches!(toks.last(), None | Some(Tok::Space(_)) | Some(Tok::Break)) {
                            toks.push(Tok::Space(*st));
                        }
                        continue;
                    }
                    let w = c.width().unwrap_or(0);
                    if word.is_empty() && no_break_before(c) {
                        // Closing punctuation stays with the wide character
                        // before it rather than starting a line.
                        if let Some(Tok::Word(parts, pw)) = toks.last_mut() {
                            push_char(parts, c, *st);
                            *pw += w;
                            continue;
                        }
                    }
                    if w == 2 {
                        // CJK and other wide characters can break anywhere.
                        flush(&mut toks, &mut word, &mut ww);
                        push_char(&mut word, c, *st);
                        ww = 2;
                        flush(&mut toks, &mut word, &mut ww);
                    } else if w == 0 && word.is_empty() {
                        // A combining mark right after a break opportunity
                        // belongs to the previous word.
                        if let Some(Tok::Word(parts, _)) = toks.last_mut()
                            && let Some((s, _)) = parts.last_mut()
                        {
                            s.push(c);
                        }
                    } else {
                        push_char(&mut word, c, *st);
                        ww += w;
                    }
                }
            }
            Inline::Break => {
                flush(&mut toks, &mut word, &mut ww);
                if let Some(Tok::Space(_)) = toks.last() {
                    toks.pop();
                }
                toks.push(Tok::Break);
            }
            Inline::Image(atom, st) => {
                flush(&mut toks, &mut word, &mut ww);
                toks.push(Tok::Image(*atom, *st));
            }
        }
    }
    flush(&mut toks, &mut word, &mut ww);
    while let Some(Tok::Space(_) | Tok::Break) = toks.last() {
        toks.pop();
    }
    toks
}

fn no_break_before(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '」'
            | '』'
            | '】'
            | '》'
            | '〉'
            | '・'
            | 'ー'
            | '…'
            | '〜'
            | ','
            | '.'
            | ';'
            | ':'
            | '!'
            | '?'
            | ')'
            | ']'
            | '}'
            | '%'
    )
}

/// Smallest and natural width of some inline content: the widest unbreakable
/// word, and the widest line when nothing is wrapped.
pub fn measure(inlines: &[Inline]) -> (usize, usize) {
    let mut min = 0;
    let mut max = 0;
    let mut line = 0;
    let mut pending = false;
    for t in tokenize(inlines) {
        match t {
            Tok::Word(_, w) | Tok::Image(ImageAtom { cols: w, .. }, _) => {
                min = min.max(w);
                line += w + pending as usize;
                pending = false;
            }
            Tok::Space(_) => pending = line > 0,
            Tok::Break => {
                max = max.max(line);
                line = 0;
                pending = false;
            }
        }
    }
    (min, max.max(line))
}

#[derive(Clone, Debug)]
enum Piece {
    Text(String, Style),
    Img(ImageAtom, Style),
}

struct LineBuf {
    pieces: Vec<Piece>,
    width: usize,
}

impl LineBuf {
    fn new() -> Self {
        LineBuf {
            pieces: Vec::new(),
            width: 0,
        }
    }
    fn push_text(&mut self, s: &str, st: Style, w: usize) {
        if let Some(Piece::Text(prev, pst)) = self.pieces.last_mut()
            && *pst == st
        {
            prev.push_str(s);
            self.width += w;
            return;
        }
        self.pieces.push(Piece::Text(s.to_string(), st));
        self.width += w;
    }
}

/// Word-wrap inline content to `width` columns. Images become blocks of
/// cells; a line holding a tall image becomes several output rows, with the
/// text sitting on the bottom row like a baseline.
pub fn wrap(inlines: &[Inline], width: usize, painter: &Painter) -> Vec<Line> {
    let width = width.max(1);
    let mut lines: Vec<LineBuf> = Vec::new();
    let mut cur = LineBuf::new();
    let mut pending: Option<Style> = None;

    for tok in tokenize(inlines) {
        match tok {
            Tok::Space(st) => {
                if cur.width > 0 {
                    pending = Some(st);
                }
            }
            Tok::Break => {
                lines.push(std::mem::replace(&mut cur, LineBuf::new()));
                pending = None;
            }
            Tok::Image(atom, st) => {
                let sp = pending.is_some() as usize;
                if cur.width > 0 && cur.width + sp + atom.cols > width {
                    lines.push(std::mem::replace(&mut cur, LineBuf::new()));
                } else if let Some(pst) = pending {
                    cur.push_text(" ", pst, 1);
                }
                pending = None;
                cur.pieces.push(Piece::Img(atom, st));
                cur.width += atom.cols;
            }
            Tok::Word(parts, w) => {
                let sp = pending.is_some() as usize;
                if cur.width + sp + w <= width {
                    if let Some(pst) = pending {
                        cur.push_text(" ", pst, 1);
                    }
                    for (s, st) in &parts {
                        cur.push_text(s, *st, s.width());
                    }
                } else if w <= width {
                    lines.push(std::mem::replace(&mut cur, LineBuf::new()));
                    for (s, st) in &parts {
                        cur.push_text(s, *st, s.width());
                    }
                } else {
                    // Longer than a whole line: break it between graphemes.
                    if cur.width > 0 {
                        if cur.width + sp + 8 <= width {
                            if let Some(pst) = pending {
                                cur.push_text(" ", pst, 1);
                            }
                        } else {
                            lines.push(std::mem::replace(&mut cur, LineBuf::new()));
                        }
                    }
                    for (s, st) in &parts {
                        for g in s.graphemes(true) {
                            let gw = g.width();
                            if cur.width + gw > width && cur.width > 0 {
                                lines.push(std::mem::replace(&mut cur, LineBuf::new()));
                            }
                            cur.push_text(g, *st, gw);
                        }
                    }
                }
                pending = None;
            }
        }
    }
    if cur.width > 0 || !cur.pieces.is_empty() || lines.is_empty() {
        lines.push(cur);
    }

    let mut out = Vec::new();
    for lb in lines {
        out.extend(finish_line(lb, painter));
    }
    out
}

fn finish_line(lb: LineBuf, painter: &Painter) -> Vec<Line> {
    let height = lb
        .pieces
        .iter()
        .map(|p| match p {
            Piece::Img(a, _) => a.rows,
            _ => 1,
        })
        .max()
        .unwrap_or(1);

    let mut spans: Vec<(String, Style)> = Vec::new();
    let mut cells: Vec<(ImageAtom, usize, Option<u32>)> = Vec::new();
    let mut col = 0;
    for p in lb.pieces {
        match p {
            Piece::Text(s, st) => {
                col += s.width();
                spans.push((s, st));
            }
            Piece::Img(a, st) => {
                cells.push((a, col, st.link));
                spans.push((
                    " ".repeat(a.cols),
                    Style {
                        link: st.link,
                        ..Style::new()
                    },
                ));
                col += a.cols;
            }
        }
    }
    let refs: Vec<(&str, Style)> = spans.iter().map(|(s, st)| (s.as_str(), *st)).collect();
    let bottom = painter.paint(&refs);

    let mut rows: Vec<Line> = (1..height).map(|_| Line::spaces(bottom.width)).collect();
    rows.push(bottom);
    for (atom, col, link) in cells {
        let top = height - atom.rows;
        for r in 0..atom.rows {
            let row = &mut rows[top + r];
            row.images.push(ImgCell {
                id: atom.id,
                col,
                row: r,
            });
            if let Some(id) = link
                && top + r + 1 < height
            {
                row.links.push(LinkSpan {
                    id,
                    start: col,
                    end: col + atom.cols,
                });
            }
        }
    }
    rows
}

/// Hard-wrap pre-formatted text (code) at exactly `width` columns.
pub fn hard_wrap(spans: &[(String, Style)], width: usize, painter: &Painter) -> Vec<Line> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut cur = LineBuf::new();
    for (s, st) in spans {
        for g in s.graphemes(true) {
            let gw = g.width();
            if cur.width + gw > width && cur.width > 0 {
                lines.push(std::mem::replace(&mut cur, LineBuf::new()));
            }
            cur.push_text(g, *st, gw);
        }
    }
    lines.push(cur);
    lines
        .into_iter()
        .map(|lb| {
            let spans: Vec<(&str, Style)> = lb
                .pieces
                .iter()
                .filter_map(|p| match p {
                    Piece::Text(s, st) => Some((s.as_str(), *st)),
                    Piece::Img(..) => None,
                })
                .collect();
            painter.paint(&spans)
        })
        .collect()
}

/// Plain text of inline content (for comparisons such as "is the link text
/// just the URL?").
pub fn plain_text(inlines: &[Inline]) -> String {
    let mut s = String::new();
    for i in inlines {
        match i {
            Inline::Text(t, _) => s.push_str(t),
            Inline::Break => s.push(' '),
            Inline::Image(..) => {}
        }
    }
    s
}

/// Remove escape sequences from a painted string.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') | Some('_') | Some('P') => {
                // String terminated by ST (ESC \) or BEL.
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| strip_ansi(&l.text)).collect()
    }

    #[test]
    fn wraps_words() {
        let p = Painter::new(false, false);
        let inl = vec![Inline::Text(
            "the quick brown fox jumps over".into(),
            Style::new(),
        )];
        assert_eq!(
            plain(&wrap(&inl, 10, &p)),
            vec!["the quick", "brown fox", "jumps over"]
        );
    }

    #[test]
    fn breaks_long_words_and_keeps_styles_glued() {
        let p = Painter::new(false, false);
        let inl = vec![
            Inline::Text("ab".into(), Style::new().bold()),
            Inline::Text("cd efghijklmnop".into(), Style::new()),
        ];
        assert_eq!(plain(&wrap(&inl, 6, &p)), vec!["abcd", "efghij", "klmnop"]);
    }

    #[test]
    fn cjk_breaks_anywhere_but_before_closing_punctuation() {
        let p = Painter::new(false, false);
        let inl = vec![Inline::Text("中文文本，日本".into(), Style::new())];
        assert_eq!(plain(&wrap(&inl, 8, &p)), vec!["中文文", "本，日本"]);
    }

    #[test]
    fn hard_breaks() {
        let p = Painter::new(false, false);
        let inl = vec![
            Inline::Text("one ".into(), Style::new()),
            Inline::Break,
            Inline::Text("two".into(), Style::new()),
        ];
        assert_eq!(plain(&wrap(&inl, 20, &p)), vec!["one", "two"]);
        assert_eq!(measure(&inl), (3, 3));
    }

    #[test]
    fn tall_images_make_rows() {
        let p = Painter::new(false, false);
        let inl = vec![
            Inline::Text("x".into(), Style::new()),
            Inline::Text(" ".into(), Style::new()),
            Inline::Image(
                ImageAtom {
                    id: 7,
                    cols: 4,
                    rows: 3,
                },
                Style::new(),
            ),
        ];
        let lines = wrap(&inl, 20, &p);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].images[0].row, 0);
        assert_eq!(lines[0].images[0].col, 2);
        assert_eq!(strip_ansi(&lines[2].text), "x     ");
    }

    #[test]
    fn records_link_columns() {
        let mut p = Painter::new(true, true);
        let rel = p.add_link("docs/guide.md");
        let abs = p.add_link("https://example.com");
        let inl = vec![
            Inline::Text("see ".into(), Style::new()),
            Inline::Text("the guide".into(), Style::new().link(rel)),
            Inline::Text(" or ".into(), Style::new()),
            Inline::Text("the site".into(), Style::new().link(abs)),
        ];
        let lines = wrap(&inl, 14, &p);
        let spans: Vec<Vec<LinkSpan>> = lines.iter().map(|l| l.links.clone()).collect();
        assert_eq!(
            spans,
            vec![
                vec![LinkSpan {
                    id: 0,
                    start: 4,
                    end: 13
                }],
                vec![LinkSpan {
                    id: 1,
                    start: 3,
                    end: 11
                }],
            ]
        );
        // Only the absolute URL is handed to the terminal.
        assert!(!lines[0].text.contains("\x1b]8;;docs"));
        assert!(lines[1].text.contains("\x1b]8;;https://example.com"));
        // Shifting a line moves its links.
        let mut l = lines[0].clone();
        l.prepend("  ", 2);
        assert_eq!(l.links[0].start, 6);
    }

    #[test]
    fn strips_escapes() {
        assert_eq!(
            strip_ansi("\x1b[1;31mhi\x1b[0m \x1b]8;;http://x\x1b\\l\x1b]8;;\x1b\\"),
            "hi l"
        );
    }
}
