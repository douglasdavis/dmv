//! A small built-in pager. Images are re-placed on every frame, cropped to
//! whatever part of them is on screen. Links to other markdown files open in
//! the pager itself, with ← to go back.

use crate::image::RenderedImage;
use crate::kitty;
use crate::page::{self, Page, Target};
use crate::style::Theme;
use crate::term::{self, RawMode, WinSize};
use crate::text::{Line, strip_ansi};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::time::Duration;
use unicode_width::UnicodeWidthChar;

pub struct Doc {
    pub lines: Vec<Line>,
    pub images: Vec<Rc<RenderedImage>>,
    /// Link targets, indexed by `LinkSpan::id`.
    pub links: Vec<String>,
    /// Heading slugs and the line each starts on.
    pub anchors: HashMap<String, usize>,
}

/// One link as the reader tabs through them. A link wrapped over several
/// lines, or a linked image several rows tall, is still one stop.
#[derive(Debug, PartialEq)]
struct Stop {
    id: u32,
    /// (line, start column, end column) of each piece.
    spans: Vec<(usize, usize, usize)>,
}

fn link_stops(lines: &[Line]) -> Vec<Stop> {
    let mut stops: Vec<Stop> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        for span in &line.links {
            let piece = (i, span.start, span.end);
            match stops.last_mut() {
                // The same link carrying on from the line above.
                Some(stop)
                    if stop.id == span.id && stop.spans.last().is_some_and(|l| l.0 + 1 >= i) =>
                {
                    stop.spans.push(piece)
                }
                _ => stops.push(Stop {
                    id: span.id,
                    spans: vec![piece],
                }),
            }
        }
    }
    stops
}

/// Where to return to with ←.
struct Visit {
    page: Rc<Page>,
    top: usize,
    selected: Option<usize>,
}

#[derive(Debug, PartialEq)]
enum Key {
    Char(char),
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Esc,
    Backspace,
    Left,
    Right,
    Tab,
    BackTab,
    WheelUp,
    WheelDown,
    /// A left click at (column, row), counted from 1.
    Click(usize, usize),
    Ctrl(u8),
    /// Not a key: the terminal's reply about an image, as (id, error code).
    Graphics(u32, String),
}

/// How long the rest of an escape sequence may take to arrive before a lone
/// ESC counts as the Esc key.
const ESC_WAIT: Duration = Duration::from_millis(50);

const HELP: &[(&str, &str)] = &[
    ("j  k  ↓  ↑", "scroll one line"),
    ("space  f  PgDn", "page down"),
    ("b  PgUp", "page up"),
    ("d  u", "half page down / up"),
    ("g  G  Home  End", "top / bottom"),
    ("/", "search"),
    ("n  N", "next / previous match"),
    ("Tab  Shift-Tab", "select next / previous link"),
    ("Enter  →  click", "open the link"),
    ("←", "go back"),
    ("Esc", "clear selection or search"),
    ("q", "quit"),
];

struct Pager<'a> {
    out: io::Stdout,
    color: bool,
    images_on: bool,
    size: WinSize,
    page: Rc<Page>,
    doc: Doc,
    top: usize,
    render: &'a mut dyn FnMut(&Page, WinSize) -> Doc,
    stops: Vec<Stop>,
    selected: Option<usize>,
    history: Vec<Visit>,
    transmitted: HashSet<usize>,
    /// Images sent again since the last key because the terminal had lost
    /// them.
    resent: HashSet<usize>,
    /// Images the terminal would not take. They are not sent again.
    refused: HashSet<usize>,
    id_base: u32,
    query: String,
    prompt: Option<String>,
    matches: Vec<(usize, usize, usize)>,
    current: Option<usize>,
    message: Option<String>,
    help: bool,
}

pub fn run(
    first: Page,
    color: bool,
    images_on: bool,
    render: &mut dyn FnMut(&Page, WinSize) -> Doc,
) -> io::Result<()> {
    let tty = term::open_tty().ok_or_else(|| io::Error::other("cannot open /dev/tty"))?;
    let fd = tty.as_raw_fd();
    let size = term::winsize(1)
        .or_else(|| term::winsize(fd))
        .unwrap_or(WinSize {
            cols: 80,
            rows: 24,
            px_w: 0,
            px_h: 0,
        });
    let page = Rc::new(first);
    let doc = render(&page, size);
    let _raw =
        RawMode::enable(fd).ok_or_else(|| io::Error::other("cannot configure the terminal"))?;
    term::watch_resize();

    let mut p = Pager {
        out: io::stdout(),
        color,
        images_on,
        size,
        page,
        stops: link_stops(&doc.lines),
        doc,
        top: 0,
        render,
        selected: None,
        history: Vec::new(),
        transmitted: HashSet::new(),
        resent: HashSet::new(),
        refused: HashSet::new(),
        id_base: 0x4d00_0000 | ((std::process::id() & 0xffff) << 8),
        query: String::new(),
        prompt: None,
        matches: Vec::new(),
        current: None,
        message: None,
        help: false,
    };
    // Alternate screen, hidden cursor, no autowrap, wheel reporting.
    p.out
        .write_all(b"\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[?1000h\x1b[?1006h")?;
    let result = p.main_loop(fd);
    let mut s = String::new();
    if p.images_on {
        for id in &p.transmitted {
            kitty::delete_image(&mut s, p.id_base + *id as u32);
        }
    }
    s.push_str("\x1b[?1006l\x1b[?1000l\x1b[?7h\x1b[?25h\x1b[?1049l");
    p.out.write_all(s.as_bytes())?;
    p.out.flush()?;
    result
}

impl Pager<'_> {
    fn height(&self) -> usize {
        self.size.rows.saturating_sub(1).max(1)
    }

    fn max_top(&self) -> usize {
        self.doc.lines.len().saturating_sub(self.height())
    }

    fn scroll(&mut self, delta: isize) {
        let t = self.top as isize + delta;
        self.top = t.clamp(0, self.max_top() as isize) as usize;
    }

    fn main_loop(&mut self, fd: i32) -> io::Result<()> {
        let mut buf: Vec<u8> = Vec::new();
        let mut redraw = true;
        loop {
            if redraw {
                self.draw()?;
            }
            let mut keys = Vec::new();
            loop {
                if term::take_resized() {
                    self.reflow();
                    self.draw()?;
                }
                // Left over in `buf` is the start of an escape sequence: give
                // the rest a moment to arrive. A lone ESC is the Esc key.
                let wait = if buf.is_empty() {
                    Duration::from_millis(250)
                } else {
                    ESC_WAIT
                };
                if term::poll_readable(fd, wait) {
                    let mut chunk = [0u8; 4096];
                    let n = term::read_some(fd, &mut chunk);
                    if n == 0 {
                        return Ok(());
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let used;
                    (keys, used) = parse_keys(&buf);
                    buf.drain(..used);
                    break;
                }
                if !buf.is_empty() {
                    if buf == b"\x1b" {
                        keys.push(Key::Esc);
                    }
                    buf.clear();
                    break;
                }
            }
            redraw = false;
            for k in keys {
                if let Key::Graphics(id, code) = k {
                    redraw |= self.image_reply(id, &code);
                    continue;
                }
                redraw = true;
                self.resent.clear();
                if !self.handle(k) {
                    return Ok(());
                }
            }
        }
    }

    /// Handle the terminal's reply about image `id`, and say whether to
    /// redraw. Only errors are asked for. ENOENT means the terminal no
    /// longer has the image: when its image storage fills up, it evicts
    /// images that are not on screen, so send this one again. That happens
    /// at most once per key, so two images that can't fit together are not
    /// sent back and forth forever. Any other error means the terminal
    /// would not take the image at all, so it is not sent again.
    fn image_reply(&mut self, id: u32, code: &str) -> bool {
        let Some(i) = id.checked_sub(self.id_base).map(|i| i as usize) else {
            return false;
        };
        if i >= self.doc.images.len() || code == "OK" || self.refused.contains(&i) {
            return false;
        }
        self.transmitted.remove(&i);
        if code != "ENOENT" {
            self.refused.insert(i);
            return false;
        }
        self.resent.insert(i)
    }

    fn reflow(&mut self) {
        let Some(size) = term::winsize(1) else { return };
        let old_len = self.doc.lines.len().max(1);
        self.size = size;
        let query = std::mem::take(&mut self.query);
        self.load_doc();
        self.top = (self.top * self.doc.lines.len() / old_len).min(self.max_top());
        if !query.is_empty() {
            self.find_all(&query);
            self.query = query;
        }
    }

    /// Render the current page afresh, dropping per-document state.
    fn load_doc(&mut self) {
        self.doc = (self.render)(&self.page, self.size);
        self.stops = link_stops(&self.doc.lines);
        self.selected = None;
        self.query.clear();
        self.matches.clear();
        self.current = None;
    }

    fn visible(&self, stop: &Stop) -> bool {
        let h = self.height();
        stop.spans
            .iter()
            .any(|&(l, ..)| l >= self.top && l < self.top + h)
    }

    /// Select the next or previous link, starting from the screen when the
    /// current selection is off it, and scroll it into view.
    fn select_link(&mut self, forward: bool) {
        let n = self.stops.len();
        if n == 0 {
            self.message = Some("No links on this page".into());
            return;
        }
        let h = self.height();
        let next = match self.selected {
            Some(i) if self.visible(&self.stops[i]) => {
                if forward {
                    (i + 1) % n
                } else {
                    (i + n - 1) % n
                }
            }
            _ if forward => self
                .stops
                .iter()
                .position(|s| s.spans[0].0 >= self.top)
                .unwrap_or(0),
            _ => self
                .stops
                .iter()
                .rposition(|s| s.spans[0].0 < self.top + h)
                .unwrap_or(n - 1),
        };
        self.selected = Some(next);
        let first = self.stops[next].spans[0].0;
        let last = self.stops[next].spans.last().map_or(first, |s| s.0);
        if first < self.top {
            self.top = first.saturating_sub(2);
        } else if last >= self.top + h {
            self.top = (last + 3).saturating_sub(h).min(first);
        }
        self.top = self.top.min(self.max_top());
        let url = &self.doc.links[self.stops[next].id as usize];
        self.message = Some(format!("→ {url}"));
    }

    fn find_anchor(&self, name: &str) -> Option<usize> {
        let anchors = &self.doc.anchors;
        anchors
            .get(name)
            .or_else(|| anchors.get(&name.to_lowercase()))
            .or_else(|| anchors.get(&page::slugify(name)))
            .copied()
    }

    fn remember(&mut self) {
        self.history.push(Visit {
            page: self.page.clone(),
            top: self.top,
            selected: self.selected,
        });
    }

    /// Follow link `id`: jump to a heading, open another markdown file, or
    /// explain why not.
    fn follow(&mut self, id: u32) {
        let url = self.doc.links[id as usize].clone();
        match page::resolve(&url, &self.page.dir) {
            Target::Anchor(name) => match self.find_anchor(&name) {
                Some(line) => {
                    self.remember();
                    self.top = line.min(self.max_top());
                    self.selected = None;
                    self.message = None;
                }
                None => self.message = Some(format!("No heading #{name} on this page")),
            },
            Target::Page(path, fragment) => match Page::load(&path) {
                Ok(p) => {
                    self.remember();
                    self.page = Rc::new(p);
                    self.load_doc();
                    self.top = 0;
                    self.message = None;
                    if let Some(name) = fragment {
                        match self.find_anchor(&name) {
                            Some(line) => self.top = line.min(self.max_top()),
                            None => self.message = Some(format!("No heading #{name} on this page")),
                        }
                    }
                }
                Err(e) => self.message = Some(format!("{e:#}")),
            },
            Target::External(u) => self.message = Some(format!("Not a local file: {u}")),
            Target::NotMarkdown(p) => {
                self.message = Some(format!("Not markdown: {}", page::display_path(&p)))
            }
            Target::Missing(p) => {
                self.message = Some(format!("Not found: {}", page::display_path(&p)))
            }
        }
    }

    fn back(&mut self) {
        let Some(visit) = self.history.pop() else {
            self.message = Some("Nothing to go back to".into());
            return;
        };
        if !Rc::ptr_eq(&visit.page, &self.page) {
            self.page = visit.page;
            self.load_doc();
        }
        self.top = visit.top.min(self.max_top());
        self.selected = visit.selected.filter(|&i| i < self.stops.len());
        self.message = None;
    }

    fn click(&mut self, x: usize, y: usize) {
        let (row, col) = (y.saturating_sub(1), x.saturating_sub(1));
        if row >= self.height() {
            return;
        }
        let line = self.top + row;
        let hit = self.stops.iter().position(|s| {
            s.spans
                .iter()
                .any(|&(l, start, end)| l == line && (start..end).contains(&col))
        });
        match hit {
            Some(i) => {
                self.selected = Some(i);
                self.follow(self.stops[i].id);
            }
            None => self.selected = None,
        }
    }

    /// Returns false to quit.
    fn handle(&mut self, key: Key) -> bool {
        let h = self.height() as isize;
        if self.help {
            self.help = false;
            return !matches!(key, Key::Char('q') | Key::Ctrl(b'c'));
        }
        if let Some(prompt) = self.prompt.as_mut() {
            match key {
                Key::Enter => {
                    let q = std::mem::take(prompt);
                    self.prompt = None;
                    self.search(q);
                }
                Key::Esc | Key::Ctrl(b'c') => self.prompt = None,
                Key::Backspace => {
                    if prompt.pop().is_none() {
                        self.prompt = None;
                    }
                }
                Key::Char(c) => prompt.push(c),
                _ => {}
            }
            return true;
        }
        self.message = None;
        match key {
            Key::Char('q') | Key::Char('Q') | Key::Ctrl(b'c') => return false,
            Key::Esc => {
                if self.selected.is_some() {
                    self.selected = None;
                } else if !self.query.is_empty() {
                    self.query.clear();
                    self.matches.clear();
                    self.current = None;
                } else {
                    return false;
                }
            }
            Key::Tab => self.select_link(true),
            Key::BackTab => self.select_link(false),
            Key::Enter | Key::Right => match self.selected {
                Some(i) if self.visible(&self.stops[i]) => self.follow(self.stops[i].id),
                _ if key == Key::Enter => self.scroll(1),
                _ => self.message = Some("Tab selects a link".into()),
            },
            Key::Left => self.back(),
            Key::Click(x, y) => self.click(x, y),
            Key::Char('j') | Key::Down | Key::Ctrl(b'e') | Key::Ctrl(b'n') => self.scroll(1),
            Key::Char('k') | Key::Up | Key::Ctrl(b'y') | Key::Ctrl(b'p') => self.scroll(-1),
            Key::WheelDown => self.scroll(3),
            Key::WheelUp => self.scroll(-3),
            Key::Char(' ') | Key::Char('f') | Key::PageDown | Key::Ctrl(b'f') => self.scroll(h),
            Key::Char('b') | Key::PageUp | Key::Ctrl(b'b') => self.scroll(-h),
            Key::Char('d') | Key::Ctrl(b'd') => self.scroll(h / 2),
            Key::Char('u') | Key::Ctrl(b'u') => self.scroll(-h / 2),
            Key::Char('g') | Key::Char('<') | Key::Home => self.top = 0,
            Key::Char('G') | Key::Char('>') | Key::End => self.top = self.max_top(),
            Key::Char('/') => self.prompt = Some(String::new()),
            Key::Char('n') => self.next_match(true),
            Key::Char('N') => self.next_match(false),
            Key::Char('?') => self.help = true,
            _ => {}
        }
        true
    }

    fn search(&mut self, q: String) {
        if q.is_empty() {
            return;
        }
        self.query = q.clone();
        self.find_all(&q);
        self.current = None;
        if self.matches.is_empty() {
            self.message = Some(format!("Pattern not found: {q}"));
            return;
        }
        self.next_match(true);
    }

    /// Smart-case search over the plain text of every line, recording the
    /// column range of each match.
    fn find_all(&mut self, q: &str) {
        let fold = !q.chars().any(char::is_uppercase);
        let norm = |c: char| {
            if fold {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                c
            }
        };
        let needle: Vec<char> = q.chars().map(norm).collect();
        self.matches.clear();
        for (i, line) in self.doc.lines.iter().enumerate() {
            let mut chars = Vec::new();
            let mut col = 0;
            for c in strip_ansi(&line.text).chars() {
                let w = c.width().unwrap_or(0);
                chars.push((norm(c), col, w));
                col += w;
            }
            let mut s = 0;
            while s + needle.len() <= chars.len() {
                if chars[s..s + needle.len()]
                    .iter()
                    .zip(&needle)
                    .all(|(a, b)| a.0 == *b)
                {
                    let last = &chars[s + needle.len() - 1];
                    self.matches.push((i, chars[s].1, last.1 + last.2));
                    s += needle.len();
                } else {
                    s += 1;
                }
            }
        }
    }

    fn next_match(&mut self, forward: bool) {
        if self.matches.is_empty() {
            if !self.query.is_empty() {
                self.message = Some(format!("Pattern not found: {}", self.query));
            }
            return;
        }
        let n = self.matches.len();
        let next = match self.current {
            Some(c) if forward => (c + 1) % n,
            Some(c) => (c + n - 1) % n,
            None if forward => self
                .matches
                .iter()
                .position(|m| m.0 >= self.top)
                .unwrap_or(0),
            None => self
                .matches
                .iter()
                .rposition(|m| m.0 < self.top)
                .unwrap_or(n - 1),
        };
        self.current = Some(next);
        let line = self.matches[next].0;
        let h = self.height();
        if line < self.top || line >= self.top + h {
            self.top = line.saturating_sub(h / 4).min(self.max_top());
        }
        self.message = Some(format!("match {}/{}", next + 1, n));
    }

    fn draw(&mut self) -> io::Result<()> {
        let h = self.height();
        let mut s = String::from("\x1b[?2026h");
        if self.images_on {
            kitty::delete_placements(&mut s);
        }
        if self.help {
            self.draw_help(&mut s, h);
        } else {
            for y in 0..h {
                let _ = write!(s, "\x1b[{};1H", y + 1);
                if let Some(line) = self.doc.lines.get(self.top + y) {
                    let idx = self.top + y;
                    let mut ranges: Vec<(usize, usize, bool)> = self
                        .matches
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| m.0 == idx)
                        .map(|(k, m)| (m.1, m.2, Some(k) == self.current))
                        .collect();
                    if let Some(stop) = self.selected.map(|i| &self.stops[i]) {
                        ranges.extend(
                            stop.spans
                                .iter()
                                .filter(|sp| sp.0 == idx)
                                .map(|sp| (sp.1, sp.2, true)),
                        );
                        ranges.sort_by_key(|r| r.0);
                    }
                    if ranges.is_empty() {
                        s.push_str(&line.text);
                    } else {
                        s.push_str(&highlight(&line.text, &ranges));
                    }
                }
                s.push_str("\x1b[0m\x1b[K");
            }
        }
        self.draw_status(&mut s);
        if self.images_on && !self.help {
            self.place_images(&mut s, h);
        }
        s.push_str("\x1b[?2026l");
        self.out.write_all(s.as_bytes())?;
        self.out.flush()
    }

    fn place_images(&mut self, s: &mut String, h: usize) {
        for y in 0..h {
            let Some(line) = self.doc.lines.get(self.top + y) else {
                break;
            };
            for c in &line.images {
                // Draw an image from its first row, or from wherever it is
                // cut off by the top of the screen.
                if c.row != 0 && y != 0 {
                    continue;
                }
                if self.refused.contains(&c.id) {
                    continue;
                }
                let img = &self.doc.images[c.id];
                let id = self.id_base + c.id as u32;
                // Errors come back as input (see `image_reply`), so an image
                // the terminal has dropped can be sent again.
                if self.transmitted.insert(c.id) {
                    kitty::transmit(s, &img.png, id, kitty::Replies::Errors);
                }
                let rows = (img.rows - c.row).min(h - y);
                let rows_px = |r: usize| (r as u64 * img.px_h as u64 / img.rows as u64) as u32;
                let y0 = rows_px(c.row);
                let y1 = rows_px(c.row + rows);
                let _ = write!(s, "\x1b[{};{}H", y + 1, c.col + 1);
                kitty::place(
                    s,
                    id,
                    y0,
                    img.px_w,
                    y1 - y0,
                    img.cols,
                    rows,
                    kitty::Replies::Errors,
                );
            }
        }
    }

    fn draw_help(&self, s: &mut String, h: usize) {
        let key_w = HELP
            .iter()
            .map(|(k, _)| k.chars().count())
            .max()
            .unwrap_or(0);
        let top = h.saturating_sub(HELP.len() + 2) / 2;
        let theme = Theme::ansi();
        for y in 0..h {
            let _ = write!(s, "\x1b[{};1H", y + 1);
            if y == top {
                s.push_str("    ");
                s.push_str(&self.paint("Keys", theme.heading));
            } else if y > top + 1 && y - top - 2 < HELP.len() {
                let (k, d) = HELP[y - top - 2];
                let pad = " ".repeat(key_w - k.chars().count() + 3);
                let _ = write!(s, "    {}{pad}{d}", self.paint(k, theme.footnote));
            }
            s.push_str("\x1b[0m\x1b[K");
        }
    }

    fn draw_status(&self, s: &mut String) {
        let theme = Theme::ansi();
        let _ = write!(s, "\x1b[{};1H\x1b[0m\x1b[K", self.size.rows);
        if let Some(p) = &self.prompt {
            let _ = write!(s, "/{p}\x1b[?25h");
            return;
        }
        s.push_str("\x1b[?25l");
        let total = self.doc.lines.len();
        let h = self.height();
        let pos = if total <= h {
            "All".to_string()
        } else if self.top == 0 {
            "Top".to_string()
        } else if self.top >= self.max_top() {
            "Bot".to_string()
        } else {
            format!("{}%", (self.top + h) * 100 / total)
        };
        let badge = " dmv ";
        // Leave the title some room; a message too long for the rest is cut.
        let room = self
            .size
            .cols
            .saturating_sub(badge.len() + 13 + pos.len() + 3);
        let right = match &self.message {
            Some(m) if m.chars().count() > room => {
                let cut: String = m.chars().take(room.saturating_sub(1)).collect();
                format!("{cut}…  {pos} ")
            }
            Some(m) => format!("{m}  {pos} "),
            None if !self.history.is_empty() => format!("{pos}  ← back  ? help "),
            None => format!("{pos}  ? help "),
        };

        let avail = self
            .size
            .cols
            .saturating_sub(badge.len() + right.chars().count() + 2);
        let title_text = &self.page.title;
        let title: String = if title_text.chars().count() > avail {
            let keep: String = title_text
                .chars()
                .rev()
                .take(avail.saturating_sub(1))
                .collect();
            format!("…{}", keep.chars().rev().collect::<String>())
        } else {
            title_text.clone()
        };
        let gap = self
            .size
            .cols
            .saturating_sub(badge.len() + 1 + title.chars().count() + right.chars().count());
        s.push_str(&self.paint(badge, theme.h1));
        s.push(' ');
        s.push_str(&self.paint(&title, crate::style::Style::new().bold()));
        s.push_str(&" ".repeat(gap));
        s.push_str(&self.paint(&right, crate::style::Style::new().dim()));
    }

    fn paint(&self, text: &str, style: crate::style::Style) -> String {
        if self.color {
            format!("{}{text}\x1b[0m", style.sgr())
        } else {
            text.to_string()
        }
    }
}

/// Reverse-video the given column ranges of a painted line. The current
/// match is also underlined.
fn highlight(text: &str, ranges: &[(usize, usize, bool)]) -> String {
    let on = |current: bool| if current { "\x1b[7;4m" } else { "\x1b[7m" };
    let mut out = String::with_capacity(text.len() + 16);
    let mut col = 0;
    let mut active: Option<bool> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Copy the escape sequence, then re-assert the highlight if an
            // SGR reset inside it would have cleared it.
            let mut seq = String::from(c);
            match chars.next() {
                Some('[') => {
                    seq.push('[');
                    for c in chars.by_ref() {
                        seq.push(c);
                        if ('\x40'..='\x7e').contains(&c) {
                            break;
                        }
                    }
                }
                Some(n) => {
                    seq.push(n);
                    while let Some(c) = chars.next() {
                        seq.push(c);
                        if c == '\x07' || (c == '\x1b' && chars.peek() == Some(&'\\')) {
                            if c == '\x1b' {
                                seq.push(chars.next().unwrap());
                            }
                            break;
                        }
                    }
                }
                None => {}
            }
            out.push_str(&seq);
            if let Some(cur) = active
                && seq.ends_with('m')
            {
                out.push_str(on(cur));
            }
            continue;
        }
        if active.is_none()
            && let Some(r) = ranges.iter().find(|r| r.0 == col)
        {
            active = Some(r.2);
            out.push_str(on(r.2));
        }
        out.push(c);
        col += c.width().unwrap_or(0);
        if active.is_some() && ranges.iter().any(|r| r.1 == col) {
            active = None;
            out.push_str("\x1b[27;24m");
        }
    }
    out
}

fn parse_keys(buf: &[u8]) -> (Vec<Key>, usize) {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        let b = buf[i];
        match b {
            0x1b => {
                if i + 1 >= buf.len() {
                    // The Esc key, or the start of a sequence split across
                    // reads. The caller decides once it has waited.
                    break;
                }
                match buf[i + 1] {
                    b'_' => {
                        // An APC string, such as a kitty graphics reply,
                        // ends with ST (ESC \).
                        let Some(len) = buf[i + 2..].windows(2).position(|w| w == b"\x1b\\") else {
                            break;
                        };
                        let body = &buf[i + 2..i + 2 + len];
                        i += 4 + len;
                        keys.extend(kitty::parse_reply(body).map(|(id, c)| Key::Graphics(id, c)));
                    }
                    b'[' => {
                        let Some(len) = buf[i + 2..].iter().position(|c| (0x40..=0x7e).contains(c))
                        else {
                            break; // incomplete; wait for more bytes
                        };
                        let params = &buf[i + 2..i + 2 + len];
                        let fin = buf[i + 2 + len];
                        i += 3 + len;
                        let p = String::from_utf8_lossy(params);
                        let key = match (fin, p.as_ref()) {
                            (b'A', _) => Some(Key::Up),
                            (b'B', _) => Some(Key::Down),
                            (b'C', _) => Some(Key::Right),
                            (b'D', _) => Some(Key::Left),
                            (b'Z', _) => Some(Key::BackTab),
                            (b'H', _) => Some(Key::Home),
                            (b'F', _) => Some(Key::End),
                            (b'~', "5") => Some(Key::PageUp),
                            (b'~', "6") => Some(Key::PageDown),
                            (b'~', "1" | "7") => Some(Key::Home),
                            (b'~', "4" | "8") => Some(Key::End),
                            (b'M', p) if p.starts_with('<') => {
                                let mut f = p[1..].split(';');
                                match (f.next(), f.next(), f.next()) {
                                    (Some("64"), ..) => Some(Key::WheelUp),
                                    (Some("65"), ..) => Some(Key::WheelDown),
                                    (Some("0"), Some(x), Some(y)) => match (x.parse(), y.parse()) {
                                        (Ok(x), Ok(y)) => Some(Key::Click(x, y)),
                                        _ => None,
                                    },
                                    _ => None,
                                }
                            }
                            _ => None,
                        };
                        keys.extend(key);
                    }
                    b'O' => {
                        if i + 2 >= buf.len() {
                            break;
                        }
                        keys.extend(match buf[i + 2] {
                            b'A' => Some(Key::Up),
                            b'B' => Some(Key::Down),
                            b'C' => Some(Key::Right),
                            b'D' => Some(Key::Left),
                            b'H' => Some(Key::Home),
                            b'F' => Some(Key::End),
                            _ => None,
                        });
                        i += 3;
                    }
                    0x1b => {
                        keys.push(Key::Esc);
                        i += 1;
                    }
                    _ => i += 2, // Alt+key: ignored
                }
            }
            b'\r' | b'\n' => {
                keys.push(Key::Enter);
                i += 1;
            }
            b'\t' => {
                keys.push(Key::Tab);
                i += 1;
            }
            0x7f | 0x08 => {
                keys.push(Key::Backspace);
                i += 1;
            }
            0x00..=0x1f => {
                keys.push(Key::Ctrl(b + b'a' - 1));
                i += 1;
            }
            _ => {
                let len = match b {
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf7 => 4,
                    _ => 1,
                };
                if i + len > buf.len() {
                    break;
                }
                if let Ok(s) = std::str::from_utf8(&buf[i..i + len]) {
                    keys.extend(s.chars().map(Key::Char));
                }
                i += len;
            }
        }
    }
    (keys, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let (k, n) = parse_keys(b"j\x1b[A\x1b[6~\x1b[<65;3;4M\x03\x1b\x1b[A");
        assert_eq!(
            k,
            vec![
                Key::Char('j'),
                Key::Up,
                Key::PageDown,
                Key::WheelDown,
                Key::Ctrl(b'c'),
                Key::Esc,
                Key::Up,
            ]
        );
        assert_eq!(n, 23);
        let (k, n) = parse_keys(b"\x1b[5");
        assert!(k.is_empty());
        assert_eq!(n, 0);
        // A trailing ESC may begin a sequence still on its way: left unread.
        let (k, n) = parse_keys(b"j\x1b");
        assert_eq!(k, vec![Key::Char('j')]);
        assert_eq!(n, 1);
    }

    #[test]
    fn graphics_replies() {
        let (k, n) = parse_keys(b"\x1b_Gi=9;ENOENT: image not found\x1b\\j\x1b_Gi=3;OK");
        assert_eq!(k, vec![Key::Graphics(9, "ENOENT".into()), Key::Char('j')]);
        // The second reply hasn't ended yet, so none of it is read: its
        // letters must not turn into keys.
        assert_eq!(n, 33);
    }

    #[test]
    fn navigation_keys() {
        let (k, n) = parse_keys(b"\x1b[D\x1bOD\x1b[C\t\x1b[Z\x1b[<0;12;5M\x1b[<0;12;5m");
        assert_eq!(
            k,
            vec![
                Key::Left,
                Key::Left,
                Key::Right,
                Key::Tab,
                Key::BackTab,
                Key::Click(12, 5)
            ]
        );
        assert_eq!(n, 33);
    }

    #[test]
    fn links_become_stops() {
        use crate::text::LinkSpan;
        let line = |spans: &[(u32, usize, usize)]| Line {
            links: spans
                .iter()
                .map(|&(id, start, end)| LinkSpan { id, start, end })
                .collect(),
            ..Line::default()
        };
        // Link 0 wraps from line 0 onto line 1; link 1 sits beside it; link
        // 0 appears again further down as a separate stop.
        let lines = vec![
            line(&[(0, 10, 20)]),
            line(&[(0, 0, 5), (1, 8, 12)]),
            line(&[]),
            line(&[(0, 2, 6)]),
        ];
        let stops = link_stops(&lines);
        assert_eq!(
            stops,
            vec![
                Stop {
                    id: 0,
                    spans: vec![(0, 10, 20), (1, 0, 5)]
                },
                Stop {
                    id: 1,
                    spans: vec![(1, 8, 12)]
                },
                Stop {
                    id: 0,
                    spans: vec![(3, 2, 6)]
                },
            ]
        );
    }

    #[test]
    fn highlights_across_styles() {
        let s = highlight("\x1b[0;1mab\x1b[0mcd", &[(1, 3, false)]);
        assert_eq!(s, "\x1b[0;1ma\x1b[7mb\x1b[0m\x1b[7mc\x1b[27;24md");
    }
}
