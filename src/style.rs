//! Text styles expressed purely in terms of the terminal's 16 ANSI colors, so
//! that output always follows the user's own terminal color scheme.

pub const RED: u8 = 1;
pub const GREEN: u8 = 2;
pub const YELLOW: u8 = 3;
pub const BLUE: u8 = 4;
pub const MAGENTA: u8 = 5;
pub const CYAN: u8 = 6;

/// A text style. Colors are ANSI palette indices 0..=15.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Option<u8>,
    pub bg: Option<u8>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub reverse: bool,
    /// Index into the painter's hyperlink table (OSC 8).
    pub link: Option<u32>,
}

impl Style {
    pub const fn new() -> Self {
        Style {
            fg: None,
            bg: None,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            strike: false,
            reverse: false,
            link: None,
        }
    }
    pub const fn fg(mut self, c: u8) -> Self {
        self.fg = Some(c);
        self
    }
    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub const fn dim(mut self) -> Self {
        self.dim = true;
        self
    }
    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
    pub const fn underline(mut self) -> Self {
        self.underline = true;
        self
    }
    pub const fn strike(mut self) -> Self {
        self.strike = true;
        self
    }
    pub const fn reverse(mut self) -> Self {
        self.reverse = true;
        self
    }
    pub fn link(mut self, id: Option<u32>) -> Self {
        if id.is_some() {
            self.link = id;
        }
        self
    }

    /// Layer `o` on top of `self`: colors and links are replaced when set,
    /// attributes accumulate.
    pub fn patch(self, o: Style) -> Style {
        Style {
            fg: o.fg.or(self.fg),
            bg: o.bg.or(self.bg),
            bold: self.bold || o.bold,
            dim: self.dim || o.dim,
            italic: self.italic || o.italic,
            underline: self.underline || o.underline,
            strike: self.strike || o.strike,
            reverse: self.reverse || o.reverse,
            link: o.link.or(self.link),
        }
    }

    /// The same style without its hyperlink.
    pub fn visual(self) -> Style {
        Style { link: None, ..self }
    }

    pub fn is_plain(&self) -> bool {
        self.visual() == Style::new()
    }

    /// A complete SGR sequence (starting from a reset) for this style.
    pub fn sgr(&self) -> String {
        let mut s = String::from("\x1b[0");
        let mut push = |n: u32| {
            s.push(';');
            s.push_str(&n.to_string());
        };
        if self.bold {
            push(1);
        }
        if self.dim {
            push(2);
        }
        if self.italic {
            push(3);
        }
        if self.underline {
            push(4);
        }
        if self.reverse {
            push(7);
        }
        if self.strike {
            push(9);
        }
        if let Some(c) = self.fg {
            push(if c < 8 {
                30 + c as u32
            } else {
                90 + (c as u32 - 8)
            });
        }
        if let Some(c) = self.bg {
            push(if c < 8 {
                40 + c as u32
            } else {
                100 + (c as u32 - 8)
            });
        }
        s.push('m');
        s
    }
}

/// Every style the renderer uses, in one place.
pub struct Theme {
    pub h1: Style,
    pub heading: Style,
    pub h6: Style,
    pub heading_marker: Style,
    pub code: Style,
    pub link_text: Style,
    pub link_url: Style,
    pub image_label: Style,
    pub image_alt: Style,
    pub quote_bar: Style,
    pub rule: Style,
    pub table_border: Style,
    pub table_header: Style,
    pub task_done: Style,
    pub task_todo: Style,
    pub footnote: Style,
    pub highlight: Style,
    pub kbd: Style,
    pub bullet: Style,
    pub term: Style,
    pub math: Style,
}

impl Theme {
    pub fn ansi() -> Theme {
        let s = Style::new();
        Theme {
            // Reverse video turns the color into a background and uses the
            // terminal's own background as the text color: works on light
            // and dark schemes alike.
            h1: s.fg(MAGENTA).bold().reverse(),
            heading: s.fg(BLUE).bold(),
            h6: s.fg(BLUE),
            heading_marker: s.fg(BLUE).dim(),
            code: s.fg(RED),
            link_text: s.fg(CYAN).underline(),
            link_url: s.dim(),
            image_label: s.dim(),
            image_alt: s.fg(MAGENTA),
            quote_bar: s.dim(),
            rule: s.dim(),
            table_border: s.dim(),
            table_header: s.bold(),
            task_done: s.fg(GREEN).bold(),
            task_todo: s.dim(),
            footnote: s.fg(CYAN),
            highlight: s.fg(YELLOW).reverse(),
            kbd: s.bold(),
            bullet: s,
            term: s.bold(),
            math: s.italic(),
        }
    }
}
