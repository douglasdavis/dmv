//! dmv — a glow-style markdown viewer for the terminal, with inline SVG
//! (and raster) images drawn through the kitty graphics protocol.

mod highlight;
mod html;
mod image;
mod kitty;
mod output;
mod page;
mod pager;
mod render;
mod style;
mod table;
mod term;
mod text;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use comrak::nodes::NodeValue;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use table::TableStyle;

const DEFAULT_WIDTH: usize = 92;
const MARGIN: usize = 2;

#[derive(Parser)]
#[command(
    name = "dmv",
    version,
    about = "Render markdown in the terminal, with inline SVG images via the kitty graphics protocol"
)]
struct Cli {
    /// Markdown file, a directory (shows its README), or "-" for stdin
    path: Option<PathBuf>,

    /// Prose width in columns, margins included [default: 92, or the
    /// terminal width when that is narrower; 0 means the terminal width]
    #[arg(short, long, value_name = "COLS")]
    width: Option<usize>,

    /// Widest a table may grow, margins included. Tables take only the room
    /// they need; past this width, cell text wraps inside its row [default:
    /// the terminal width]
    #[arg(long, value_name = "COLS")]
    table_width: Option<usize>,

    /// Print to stdout instead of opening the pager (the pager is also
    /// skipped when stdout is not a terminal). In the pager, Tab selects a
    /// link, Enter opens markdown files in place and ← goes back; ? lists
    /// all the keys
    #[arg(short = 'P', long)]
    no_pager: bool,

    /// When to use color (the terminal's own 16-color palette)
    #[arg(long, value_enum, value_name = "WHEN", default_value_t = When::Auto)]
    color: When,

    /// When to draw images with the kitty graphics protocol
    #[arg(long, value_enum, value_name = "WHEN", default_value_t = When::Auto)]
    images: When,

    /// Also fetch http(s) images, such as README badges (uses curl)
    #[arg(long)]
    remote_images: bool,

    /// Tallest an image may be: a number of rows, or a percentage of the
    /// terminal height ("100%" fits an image on one screen). Taller images
    /// are scaled down, so they also get narrower [default: no limit]
    #[arg(long, value_name = "ROWS|PCT%", value_parser = image::MaxHeight::parse)]
    image_max_height: Option<image::MaxHeight>,

    /// Paint a background behind images, e.g. "#fff" for dark drawings on a
    /// transparent background
    #[arg(long, value_name = "HEX")]
    image_bg: Option<String>,

    /// Table border style
    #[arg(long, value_enum, value_name = "STYLE", default_value_t = TableStyle::Rounded)]
    table_style: TableStyle,

    /// Print each link's URL after its text, as glow does. Without this,
    /// links show only their text, which stays clickable in terminals that
    /// support OSC 8 hyperlinks
    #[arg(long)]
    show_urls: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum When {
    Auto,
    Always,
    Never,
}

fn main() {
    // Behave like a normal Unix filter when piped into `head` and friends.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    if let Err(e) = run(Cli::parse()) {
        eprintln!("dmv: {e:#}");
        std::process::exit(1);
    }
}

pub fn comrak_options() -> comrak::Options<'static> {
    let mut o = comrak::Options::default();
    o.extension.strikethrough = true;
    o.extension.table = true;
    o.extension.autolink = true;
    o.extension.tasklist = true;
    o.extension.footnotes = true;
    o.extension.description_lists = true;
    o.extension.alerts = true;
    o.extension.math_dollars = true;
    o.extension.front_matter_delimiter = Some("---".into());
    o
}

fn run(cli: Cli) -> Result<()> {
    let first = read_input(cli.path.as_deref())?;

    let stdout_tty = term::is_tty(1);
    let pager = !cli.no_pager && stdout_tty;
    let color = match cli.color {
        When::Always => true,
        When::Never => false,
        When::Auto => {
            stdout_tty
                && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
                && std::env::var("TERM").is_ok_and(|t| t != "dumb")
        }
    };
    let winsize = term::winsize(1).or_else(|| {
        term::open_tty().and_then(|t| term::winsize(std::os::fd::AsRawFd::as_raw_fd(&t)))
    });

    let arena = comrak::Arena::new();
    let root = comrak::parse_document(&arena, &first.source, &comrak_options());

    // Only talk to the terminal about graphics if there is something to
    // draw: in this document, or, in the pager, in one a link leads to.
    let mut graphics = None;
    let images_on = (pager || has_images(root))
        && match cli.images {
            When::Never => false,
            When::Always => true,
            When::Auto => {
                stdout_tty && !term::in_multiplexer() && {
                    graphics = term::query_graphics();
                    match graphics {
                        Some(g) => g.kitty,
                        None => term::env_suggests_kitty(),
                    }
                }
            }
        };
    let cell = winsize
        .and_then(|w| w.cell())
        .or(graphics.and_then(|g| g.cell))
        .unwrap_or((10.0, 20.0));
    let background = match &cli.image_bg {
        Some(c) => Some(image::parse_hex_color(c).with_context(|| format!("invalid color {c:?}"))?),
        None => None,
    };
    let mut store = images_on.then(|| {
        let mut store = image::ImageStore::new(
            first.dir.clone(),
            cli.remote_images,
            cell,
            winsize.map_or(40, |w| w.rows),
            background,
        );
        store.max_height = cli.image_max_height.unwrap_or_default();
        store
    });

    let hl = highlight::Highlighter::new();
    let options_for = |cols: Option<usize>| {
        // Totals include the margins on both sides.
        let text = match cli.width {
            Some(0) => cols.unwrap_or(DEFAULT_WIDTH),
            Some(w) => w,
            None => cols.map_or(DEFAULT_WIDTH, |c| c.min(DEFAULT_WIDTH)),
        };
        // Tables and images may use the whole terminal, and never less room
        // than the prose has.
        let wide = cols.unwrap_or(text).max(text);
        let table = match cli.table_width {
            None | Some(0) => wide,
            Some(w) => w,
        };
        let margin = if text >= 40 { MARGIN } else { 0 };
        let inner = |total: usize| total.saturating_sub(2 * margin).max(8);
        render::RenderOptions {
            text_width: inner(text),
            table_width: inner(table),
            image_width: inner(wide),
            margin,
            color,
            hyperlinks: true,
            show_urls: cli.show_urls,
            table_style: cli.table_style,
        }
    };

    if pager {
        // The pager may follow links to other documents, so it gets a way to
        // render any page rather than this one parsed tree.
        let mut render_page = |page: &page::Page, ws: term::WinSize| {
            if let Some(store) = store.as_mut() {
                if let Some(cell) = ws.cell() {
                    store.cell = cell;
                }
                store.screen_rows = ws.rows;
                store.base_dir.clone_from(&page.dir);
            }
            let arena = comrak::Arena::new();
            let root = comrak::parse_document(&arena, &page.source, &comrak_options());
            let r = render::render(root, &options_for(Some(ws.cols)), store.as_mut(), &hl);
            let images = store
                .as_ref()
                .map(|s| s.rendered.clone())
                .unwrap_or_default();
            pager::Doc {
                lines: r.lines,
                images,
                links: r.links,
                anchors: r.anchors,
            }
        };
        pager::run(first, color, images_on, &mut render_page)?;
        return Ok(());
    }

    let lines = render::render(
        root,
        &options_for(winsize.map(|w| w.cols)),
        store.as_mut(),
        &hl,
    )
    .lines;
    let images = store
        .as_ref()
        .map(|s| s.rendered.as_slice())
        .unwrap_or_default();
    let out = output::format(&lines, images, images_on, winsize.map(|w| w.rows));
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(out.as_bytes())?;
    stdout.flush()?;
    Ok(())
}

/// Read the first document: a file, a directory's README, or stdin.
fn read_input(path: Option<&Path>) -> Result<page::Page> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let read_stdin = || -> Result<page::Page> {
        let mut buf = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buf)
            .context("reading stdin")?;
        Ok(page::Page::new(
            "stdin".into(),
            cwd.clone(),
            &String::from_utf8_lossy(&buf),
        ))
    };
    match path {
        Some(p) if p.as_os_str() == "-" => read_stdin(),
        Some(p) => page::Page::load(p),
        None if !std::io::stdin().is_terminal() => read_stdin(),
        None => match page::find_readme(&cwd) {
            Some(p) => page::Page::load(&p),
            None => {
                bail!("no README found in the current directory; pass a markdown file (see --help)")
            }
        },
    }
}

fn has_images<'a>(root: &'a comrak::nodes::AstNode<'a>) -> bool {
    root.descendants().any(|n| match &n.data.borrow().value {
        NodeValue::Image(_) => true,
        NodeValue::HtmlBlock(h) => html_has_image(&h.literal),
        NodeValue::HtmlInline(h) => html_has_image(h),
        _ => false,
    })
}

fn html_has_image(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("<img") || l.contains("<svg")
}
