---
title: front matter is hidden
---

<p align="center">
  <img src="logo.svg" width="200" alt="dmv logo"><br>
  <b>A glow-style markdown viewer</b>
</p>

[![build](badge.svg)](https://example.com/ci) [![build](badge.svg)](https://example.com/ci)

# dmv

**dmv** renders _markdown_ in the terminal using your terminal's own
16-color palette, wraps text at a configurable width (92 columns by
default), and draws ~~ASCII art~~ real SVG images with the kitty graphics
protocol. Inline `code`, [links](https://github.com/charmbracelet/glow),
and footnotes[^1] work too.

## Images

An SVG drawn inline:

![bar chart](chart.svg)

Wide drawings may use the whole terminal, not just the 92-column text width:

![timeline](wide.svg)

And one written straight into the document:

<svg width="120" height="40" viewBox="0 0 120 40">
  <circle cx="20" cy="20" r="16" fill="#f38ba8"/>
  <circle cx="60" cy="20" r="16" fill="#a6e3a1"/>
  <circle cx="100" cy="20" r="16" fill="#89b4fa"/>
</svg>

## Tables

| Option | Default | Description |
|:-------|:-------:|-------------|
| `-w`, `--width` | 92 | Text width in columns, margins included. Narrower terminals shrink it automatically; `0` means "use the whole terminal". |
| `-P`, `--no-pager` | off | The pager, with search, is the default.<br>This prints to stdout instead. |
| `--table-width` | terminal | Tables may grow wider than the prose, up to this width, and still wrap text inside their rows when they reach it. |
| `--table-style` | rounded | One of `rounded`, `square`, `minimal` or `ascii`. |

## Lists

- Plain bullets
  - nested bullets
    - and deeper

- [x] Task lists
- [ ] with checkboxes

9. Ordered lists
10. keep their numbers
11. right-aligned

> Block quotes get a bar down the side,
> and wrap neatly when the text runs long enough to need a second line.

> [!WARNING]
> GitHub-style alerts are colored by type.

## Code

```rust
/// Highlighted with ANSI colors.
fn main() {
    let width = 92; // default
    println!("hello, {}!", "world");
}
```

---

[^1]: Footnotes are collected at the end.
