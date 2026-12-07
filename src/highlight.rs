//! Syntax highlighting for fenced code blocks, mapped onto the 16 ANSI
//! colors so code follows the terminal's color scheme.
//!
//! The syntect theme is built in code. Its colors are not real RGB values:
//! alpha 0 means "ANSI palette index in the red channel", alpha 1 means the
//! terminal's default foreground and alpha 2 means dimmed default foreground.

use crate::style::{BLUE, CYAN, GREEN, MAGENTA, RED, Style, YELLOW};
use std::cell::OnceCell;
use std::str::FromStr;
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

const DEFAULT: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 1,
};
const DIM: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 2,
};

const fn ansi(n: u8) -> Color {
    Color {
        r: n,
        g: 0,
        b: 0,
        a: 0,
    }
}

pub struct Highlighter {
    syntaxes: OnceCell<SyntaxSet>,
    theme: Theme,
}

impl Highlighter {
    pub fn new() -> Highlighter {
        Highlighter {
            syntaxes: OnceCell::new(),
            theme: ansi_theme(),
        }
    }

    /// Highlight `code` as language `lang`. Returns one span list per line,
    /// or `None` when the language is unknown.
    pub fn highlight(&self, code: &str, lang: &str) -> Option<Vec<Vec<(String, Style)>>> {
        let lang = lang.trim();
        if lang.is_empty() {
            return None;
        }
        let ss = self.syntaxes.get_or_init(SyntaxSet::load_defaults_newlines);
        let token = match lang.to_ascii_lowercase().as_str() {
            "shell" | "console" | "zsh" | "fish" | "sh" => "bash".to_string(),
            "jsonc" | "json5" => "json".to_string(),
            "ts" | "typescript" | "tsx" | "jsx" | "mjs" | "cjs" => "js".to_string(),
            "toml" | "ini" | "cfg" | "conf" => "ini".to_string(),
            "c++" => "cpp".to_string(),
            "golang" => "go".to_string(),
            "py3" | "python3" => "py".to_string(),
            "yml" => "yaml".to_string(),
            "md" => "markdown".to_string(),
            other => other.to_string(),
        };
        let syntax = ss.find_syntax_by_token(&token)?;
        let mut h = HighlightLines::new(syntax, &self.theme);
        let mut out = Vec::new();
        for line in LinesWithEndings::from(code) {
            let ranges = h.highlight_line(line, ss).ok()?;
            let mut spans = Vec::new();
            for (st, text) in ranges {
                let text = text.trim_end_matches(['\n', '\r']);
                if text.is_empty() {
                    continue;
                }
                spans.push((text.to_string(), convert(st)));
            }
            out.push(spans);
        }
        Some(out)
    }
}

fn convert(st: syntect::highlighting::Style) -> Style {
    let mut s = Style::new();
    match st.foreground.a {
        0 => s.fg = Some(st.foreground.r),
        2 => s.dim = true,
        _ => {}
    }
    s.bold = st.font_style.contains(FontStyle::BOLD);
    s.italic = st.font_style.contains(FontStyle::ITALIC);
    s.underline = st.font_style.contains(FontStyle::UNDERLINE);
    s
}

fn ansi_theme() -> Theme {
    let none = FontStyle::empty();
    let rules: &[(&str, Color, FontStyle)] = &[
        (
            "comment, punctuation.definition.comment",
            DIM,
            FontStyle::ITALIC,
        ),
        (
            "string, punctuation.definition.string, constant.other.symbol",
            ansi(GREEN),
            none,
        ),
        ("string.regexp, constant.character.escape", ansi(CYAN), none),
        (
            "constant.numeric, constant.language, constant.character, constant.other, support.constant",
            ansi(YELLOW),
            none,
        ),
        (
            "keyword, storage, keyword.operator.word, keyword.operator.logical.python",
            ansi(MAGENTA),
            none,
        ),
        ("keyword.operator, punctuation", DEFAULT, none),
        (
            "entity.name.function, support.function, variable.function, meta.function-call entity.name",
            ansi(BLUE),
            none,
        ),
        (
            "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, \
             entity.name.trait, entity.name.interface, entity.name.impl, support.type, \
             support.class, storage.type.primitive, entity.other.inherited-class",
            ansi(CYAN),
            none,
        ),
        (
            "variable.language, variable.parameter.function.language.special",
            ansi(RED),
            none,
        ),
        ("entity.name.tag, meta.tag.sgml", ansi(BLUE), none),
        ("entity.other.attribute-name", ansi(YELLOW), none),
        (
            "support.type.property-name, meta.mapping.key string, entity.name.tag.yaml, \
             meta.structure.dictionary.key.json string",
            ansi(BLUE),
            none,
        ),
        (
            "meta.annotation, meta.attribute, meta.decorator, punctuation.definition.annotation",
            ansi(YELLOW),
            none,
        ),
        (
            "entity.name.namespace, entity.name.module, meta.path",
            ansi(CYAN),
            none,
        ),
        (
            "variable.other.constant, entity.name.constant",
            ansi(YELLOW),
            none,
        ),
        (
            "entity.name.macro, support.macro, support.function.macro",
            ansi(BLUE),
            FontStyle::BOLD,
        ),
        (
            "markup.heading, entity.name.section",
            ansi(BLUE),
            FontStyle::BOLD,
        ),
        ("markup.bold", DEFAULT, FontStyle::BOLD),
        ("markup.italic", DEFAULT, FontStyle::ITALIC),
        (
            "markup.underline.link, markup.underline",
            ansi(CYAN),
            FontStyle::UNDERLINE,
        ),
        ("markup.raw", ansi(RED), none),
        (
            "markup.inserted, meta.diff.header.to-file",
            ansi(GREEN),
            none,
        ),
        (
            "markup.deleted, meta.diff.header.from-file",
            ansi(RED),
            none,
        ),
        ("markup.changed, meta.diff.range", ansi(YELLOW), none),
        ("markup.quote", DIM, FontStyle::ITALIC),
        ("invalid", ansi(RED), FontStyle::UNDERLINE),
    ];
    let scopes = rules
        .iter()
        .filter_map(|(sel, fg, fs)| {
            Some(ThemeItem {
                scope: ScopeSelectors::from_str(sel).ok()?,
                style: StyleModifier {
                    foreground: Some(*fg),
                    background: None,
                    font_style: Some(*fs),
                },
            })
        })
        .collect();
    Theme {
        name: Some("ansi".into()),
        author: None,
        settings: ThemeSettings {
            foreground: Some(DEFAULT),
            ..ThemeSettings::default()
        },
        scopes,
    }
}
