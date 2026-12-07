//! Just enough HTML to cope with what shows up in real-world markdown:
//! `<img>`, inline `<svg>`, `<br>`, simple formatting tags, `align="center"`
//! wrappers, comments and character references.

#[derive(Clone, Debug)]
pub struct Tag {
    pub name: String,
    pub closing: bool,
    pub self_closing: bool,
    pub attrs: Vec<(String, String)>,
}

impl Tag {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Does this tag ask for its content to be centered?
    pub fn centers(&self) -> bool {
        if self.name == "center" {
            return true;
        }
        if self
            .attr("align")
            .is_some_and(|a| a.eq_ignore_ascii_case("center"))
        {
            return true;
        }
        self.attr("style").is_some_and(|s| {
            let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
            s.to_ascii_lowercase().contains("text-align:center")
        })
    }
}

#[derive(Clone, Debug)]
pub enum Token<'a> {
    Text(&'a str),
    Tag(Tag),
    /// A complete `<svg>…</svg>` element.
    Svg(&'a str),
    Comment,
}

pub fn tokenize(html: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut text_start = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &html[i..];
        let consumed = if rest.starts_with("<!--") {
            let end = rest.find("-->").map(|e| e + 3).unwrap_or(rest.len());
            Some((Token::Comment, end))
        } else if starts_with_tag(rest, "svg") {
            let end = svg_end(rest);
            Some((Token::Svg(&rest[..end]), end))
        } else if rest.len() > 1
            && (bytes[i + 1].is_ascii_alphabetic()
                || bytes[i + 1] == b'/'
                || bytes[i + 1] == b'!'
                || bytes[i + 1] == b'?')
        {
            parse_tag(rest).map(|(t, n)| (t.map(Token::Tag).unwrap_or(Token::Comment), n))
        } else {
            None
        };
        match consumed {
            Some((tok, n)) => {
                if text_start < i {
                    out.push(Token::Text(&html[text_start..i]));
                }
                out.push(tok);
                i += n;
                text_start = i;
            }
            None => i += 1,
        }
    }
    if text_start < html.len() {
        out.push(Token::Text(&html[text_start..]));
    }
    out
}

fn starts_with_tag(s: &str, name: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < name.len() + 2 || b[0] != b'<' {
        return false;
    }
    let n = &s[1..1 + name.len()];
    n.eq_ignore_ascii_case(name)
        && matches!(
            b[1 + name.len()],
            b' ' | b'>' | b'\n' | b'\t' | b'\r' | b'/'
        )
}

/// Length of the `<svg>` element at the start of `s`, honoring nesting.
fn svg_end(s: &str) -> usize {
    let lower = s.to_ascii_lowercase();
    let mut depth = 0usize;
    let mut i = 0;
    while i < lower.len() {
        let r = &lower[i..];
        if starts_with_tag(r, "svg") {
            // A self-closing <svg/> does not nest.
            let close = r.find('>').unwrap_or(r.len() - 1);
            if !r[..close].ends_with('/') {
                depth += 1;
            }
            i += close + 1;
            continue;
        }
        if r.starts_with("</svg") {
            depth = depth.saturating_sub(1);
            let close = r.find('>').unwrap_or(r.len() - 1);
            i += close + 1;
            if depth == 0 {
                return i;
            }
            continue;
        }
        i += r.chars().next().map(char::len_utf8).unwrap_or(1);
    }
    s.len()
}

/// Parse one tag at the start of `s`. Returns `None` for the tag when it is a
/// declaration or processing instruction, and the bytes consumed.
fn parse_tag(s: &str) -> Option<(Option<Tag>, usize)> {
    let b = s.as_bytes();
    // Find the closing '>' while respecting quoted attribute values.
    let mut i = 1;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        match (quote, b[i]) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"') | (None, b'\'') => quote = Some(b[i]),
            (None, b'>') => break,
            _ => {}
        }
        i += 1;
    }
    if i >= b.len() {
        return None;
    }
    let end = i + 1;
    let inner = &s[1..i];
    if inner.starts_with('!') || inner.starts_with('?') {
        return Some((None, end));
    }
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, inner),
    };
    let (self_closing, inner) = match inner.trim_end().strip_suffix('/') {
        Some(r) => (true, r),
        None => (false, inner),
    };
    let name_end = inner
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(inner.len());
    let name = inner[..name_end].to_ascii_lowercase();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let attrs = parse_attrs(&inner[name_end..]);
    Some((
        Some(Tag {
            name,
            closing,
            self_closing,
            attrs,
        }),
        end,
    ))
}

fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = s.char_indices().peekable();
    loop {
        while chars
            .peek()
            .is_some_and(|(_, c)| c.is_whitespace() || *c == '/')
        {
            chars.next();
        }
        let Some(&(start, _)) = chars.peek() else {
            break;
        };
        let mut end = s.len();
        while let Some(&(j, c)) = chars.peek() {
            if c.is_whitespace() || c == '=' || c == '/' {
                end = j;
                break;
            }
            chars.next();
        }
        let key = s[start..end].to_ascii_lowercase();
        while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
            chars.next();
        }
        let mut value = String::new();
        if chars.peek().is_some_and(|(_, c)| *c == '=') {
            chars.next();
            while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
                chars.next();
            }
            match chars.peek().map(|&(_, c)| c) {
                Some(q @ ('"' | '\'')) => {
                    chars.next();
                    for (_, c) in chars.by_ref() {
                        if c == q {
                            break;
                        }
                        value.push(c);
                    }
                }
                _ => {
                    while let Some(&(_, c)) = chars.peek() {
                        if c.is_whitespace() {
                            break;
                        }
                        value.push(c);
                        chars.next();
                    }
                }
            }
        }
        if !key.is_empty() {
            out.push((key, decode_entities(&value)));
        }
    }
    out
}

/// Decode HTML character references.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let semi = rest[..rest.len().min(12)].find(';');
        let decoded = semi.and_then(|e| {
            let name = &rest[1..e];
            let c = if let Some(num) = name.strip_prefix('#') {
                let n = match num.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => num.parse().ok(),
                };
                n.and_then(char::from_u32)
                    .filter(|c| !c.is_control() || *c == '\n')
            } else {
                named_entity(name)
            };
            c.map(|c| (c, e + 1))
        });
        match decoded {
            Some((c, n)) => {
                out.push(c);
                rest = &rest[n..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "laquo" => '«',
        "raquo" => '»',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "bull" => '•',
        "middot" => '·',
        "times" => '×',
        "divide" => '÷',
        "deg" => '°',
        "plusmn" => '±',
        "larr" => '←',
        "rarr" => '→',
        "uarr" => '↑',
        "darr" => '↓',
        "harr" => '↔',
        "check" => '✓',
        "emsp" | "ensp" | "thinsp" => ' ',
        "zwj" => '\u{200d}',
        "zwnj" => '\u{200c}',
        _ => return None,
    })
}

/// Tags that start a new block of text when they open or close.
pub fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "center"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "main"
            | "aside"
            | "figure"
            | "figcaption"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "table"
            | "thead"
            | "tbody"
            | "tr"
            | "details"
            | "summary"
            | "blockquote"
            | "pre"
            | "hr"
            | "picture"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_img() {
        let toks =
            tokenize(r#"<p align="center"><img src='logo.svg' width=200 alt="A &amp; B"/></p>"#);
        let tags: Vec<&Tag> = toks
            .iter()
            .filter_map(|t| match t {
                Token::Tag(t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(tags.len(), 3);
        assert!(tags[0].centers());
        assert_eq!(tags[1].name, "img");
        assert_eq!(tags[1].attr("src"), Some("logo.svg"));
        assert_eq!(tags[1].attr("width"), Some("200"));
        assert_eq!(tags[1].attr("alt"), Some("A & B"));
        assert!(tags[1].self_closing);
        assert!(tags[2].closing);
    }

    #[test]
    fn extracts_svg() {
        let html = "before <svg width='10'><svg></svg><rect/></svg> after";
        let toks = tokenize(html);
        assert!(matches!(toks[1], Token::Svg(s) if s.ends_with("</svg>") && s.contains("rect")));
        assert!(matches!(toks[2], Token::Text(" after")));
    }

    #[test]
    fn entities() {
        assert_eq!(
            decode_entities("a &lt;b&gt; &#65;&#x42; &bogus; &"),
            "a <b> AB &bogus; &"
        );
    }
}
