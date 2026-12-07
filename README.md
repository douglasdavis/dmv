# dmv

> [!NOTE]
> This project was created for personal use and almost entirely with
> Claude Opus 5.5. I currently work on a team that heavily uses
> Markdown (with inline SVG format diagrams) for documenting software
> architecture, and I needed a good place to read those files.

dmv (Doug's Markdown Viewer) is a
[glow](https://github.com/charmbracelet/glow)-style markdown renderer and
viewer for the terminal.

- **Inline images.** SVG (plus PNG, JPEG, GIF and WebP) is drawn with the
  [kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/):
  `![alt](file.svg)`, `<img src=… width=…>`, `data:` URLs and inline `<svg>`
  elements. Images are sized to whole terminal cells, flow with the text, and
  can be as wide as the terminal.
- **Terminal colors.** Everything is drawn with the 16 ANSI colors, so output
  follows your terminal's color scheme, light or dark. Code blocks are
  syntax-highlighted with the same palette.
- **Tables that wrap.** Columns are fitted to the width, and long cells wrap
  onto extra lines inside their row. `<br>` in a cell starts a new line.
- **92-column prose by default.** Set any width with `-w`. Tables and images
  are not held to it: they can use the whole terminal.
- **Built-in pager**, on by default, with search. Images stay in place as you
  scroll. Links to other markdown files open in the pager, and ← goes back.
  `-P` prints to stdout instead.
- GitHub-flavored markdown: tables, task lists, strikethrough, autolinks,
  footnotes, alerts (`> [!NOTE]`), plus definition lists, math and
  `<p align="center">` blocks, which are centered.

## Usage

```sh
cargo install --path .

dmv README.md            # view it in the pager
dmv -P README.md         # print to stdout instead
dmv docs/                # a directory shows its README
cat notes.md | dmv       # read stdin
dmv -w 0 README.md       # use the full terminal width
dmv examples/demo.md     # a tour of the features
```

| Option | Default | |
|---|---|---|
| `-w`, `--width <COLS>` | 92 | Prose width including margins. Narrower terminals shrink it; `0` means the full terminal width. |
| `--table-width <COLS>` | terminal | Widest a table may grow, including margins. Tables take only the room they need, and wrap cell text inside their rows at this width. |
| `-P`, `--no-pager` | off | Print to stdout instead of the pager. Output that isn't a terminal is never paged. |
| `--color <WHEN>` | auto | `auto`, `always` or `never`. `auto` respects `NO_COLOR`. |
| `--images <WHEN>` | auto | `auto` asks the terminal whether it supports kitty graphics. |
| `--image-max-height <ROWS\|PCT%>` | none | Tallest an image may be: rows (`60`) or a share of the terminal height (`100%` fits one screen). Taller images are scaled down, which also makes them narrower. |
| `--remote-images` | off | Also fetch `http(s)` images, such as badges. Uses `curl`. |
| `--image-bg <HEX>` | none | Background behind images, e.g. `#fff` for dark line art. |
| `--table-style <STYLE>` | rounded | `rounded`, `square`, `minimal` (glow-like) or `ascii`. |
| `--show-urls` | off | Print each link's URL after its text, as glow does. Without it, links show only their text, which stays clickable where the terminal supports OSC 8. |

## The pager

| Keys | |
|---|---|
| `j` `k` `↓` `↑` | Scroll one line |
| space `f` PgDn, `b` PgUp | Page down, page up |
| `d` `u` | Half a page down, up |
| `g` `G` Home End | Top, bottom |
| `/`, `n` `N` | Search (lowercase ignores case), next and previous match |
| Tab, Shift-Tab | Select the next or previous link. The status bar shows where it goes. |
| Enter, `→`, click | Open the link |
| `←` | Go back to the previous page, where you left it |
| Esc | Clear the selection, then the search |
| `?` | Show the keys |
| `q` | Quit |

Links to markdown files on disk (`docs/guide.md`, `../README.md`, `file://` URLs)
open in the pager. So do links to a folder that has a README. A
`#heading` link, alone or after a file name, scrolls to that heading, using
GitHub's anchor names. dmv doesn't open web links or files that aren't
markdown. Those stay clickable in the terminal where it supports OSC 8.

## Images

Images need a terminal that supports the kitty graphics protocol, such
as kitty, Ghostty, WezTerm or Rex. Rex draws them even when dmv runs
in a session on a remote machine. With `--images auto`, dmv sends the
protocol's query and only draws images when the terminal answers.
Otherwise images are shown as `Image: alt → path`, as in glow. Images
are not drawn inside tmux or screen.

Images keep their natural size (one CSS pixel is about a nineteenth of
a text row) up to the full terminal width. Height is not limited
unless you set `--image-max-height`: a tall diagram scrolls like the
text around it. `width="50%"` is relative to the prose width. Relative
image paths are resolved against the markdown file's directory. Remote
images are only fetched with `--remote-images`.

## License

MIT. See [LICENSE](LICENSE).
