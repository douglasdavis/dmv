//! Loading images (SVG first and foremost, plus common raster formats),
//! sizing them to whole terminal cells and rasterizing them to PNG for the
//! kitty graphics protocol.

use crate::text::ImageAtom;
use base64::Engine;
use resvg::{tiny_skia, usvg};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// Device pixels per CSS pixel are estimated from the cell height: a cell
/// is roughly one line of 16px text, about 19 CSS pixels tall.
const CSS_PX_PER_CELL_ROW: f32 = 19.0;
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Largest raster we will draw. Images may be taller than the screen (long
/// diagrams), so this, not the screen height, bounds their size.
const MAX_PIXELS: f32 = 24_000_000.0;

pub struct RenderedImage {
    pub png: Vec<u8>,
    pub cols: usize,
    pub rows: usize,
    pub px_w: u32,
    pub px_h: u32,
}

pub enum Source<'a> {
    /// A URL or path from markdown or an `<img src>`.
    Url(&'a str),
    /// The text of an inline `<svg>` element.
    InlineSvg(&'a str),
}

#[derive(Clone, Copy, Debug)]
pub enum Dim {
    Px(f32),
    Percent(f32),
}

impl Dim {
    pub fn parse(s: &str) -> Option<Dim> {
        let s = s.trim();
        if let Some(p) = s.strip_suffix('%') {
            return p
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|v| *v > 0.0)
                .map(Dim::Percent);
        }
        let s = s.strip_suffix("px").unwrap_or(s);
        s.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| *v > 0.0)
            .map(Dim::Px)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SizeHint {
    pub width: Option<Dim>,
    pub height: Option<Dim>,
}

/// The tallest an image may be: `--image-max-height`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum MaxHeight {
    #[default]
    Unlimited,
    Rows(usize),
    /// Percent of the rows visible at once (the terminal height less one
    /// line, which the pager's status bar takes).
    Percent(f32),
}

impl MaxHeight {
    /// Parse "60" (rows) or "100%" (of the terminal height). Zero means no
    /// limit.
    pub fn parse(s: &str) -> Result<MaxHeight, String> {
        let s = s.trim();
        let bad =
            || format!("expected a number of rows like 60, or a percentage like 100%, not {s:?}");
        if let Some(p) = s.strip_suffix('%') {
            let p: f32 = p.trim().parse().map_err(|_| bad())?;
            return if !p.is_finite() || p < 0.0 {
                Err(bad())
            } else if p == 0.0 {
                Ok(MaxHeight::Unlimited)
            } else {
                Ok(MaxHeight::Percent(p))
            };
        }
        match s.parse::<usize>().map_err(|_| bad())? {
            0 => Ok(MaxHeight::Unlimited),
            n => Ok(MaxHeight::Rows(n)),
        }
    }

    /// The limit in rows on a terminal `screen_rows` tall.
    pub fn rows(self, screen_rows: usize) -> Option<usize> {
        match self {
            MaxHeight::Unlimited => None,
            MaxHeight::Rows(n) => Some(n),
            MaxHeight::Percent(p) => {
                let visible = screen_rows.saturating_sub(1).max(1) as f32;
                Some(((visible * p / 100.0).floor() as usize).max(1))
            }
        }
    }
}

pub struct ImageStore {
    /// Relative image paths are resolved against this.
    pub base_dir: PathBuf,
    allow_remote: bool,
    /// Cell size in device pixels.
    pub cell: (f32, f32),
    /// Terminal height in rows, the base for percentage heights.
    pub screen_rows: usize,
    pub max_height: MaxHeight,
    background: Option<[u8; 3]>,
    trees: HashMap<u64, Option<Rc<usvg::Tree>>>,
    cache: HashMap<(u64, usize, usize), usize>,
    pub rendered: Vec<Rc<RenderedImage>>,
    fontdb: Option<Arc<usvg::fontdb::Database>>,
}

impl ImageStore {
    pub fn new(
        base_dir: PathBuf,
        allow_remote: bool,
        cell: (f32, f32),
        screen_rows: usize,
        background: Option<[u8; 3]>,
    ) -> ImageStore {
        ImageStore {
            base_dir,
            allow_remote,
            cell,
            screen_rows: screen_rows.max(1),
            max_height: MaxHeight::Unlimited,
            background,
            trees: HashMap::new(),
            cache: HashMap::new(),
            rendered: Vec::new(),
            fontdb: None,
        }
    }

    /// Load, size and rasterize an image so that it is at most `max_cols`
    /// cells wide. Percentage widths are relative to `base_cols`, the width
    /// of the surrounding text. Returns `None` if it cannot be shown.
    pub fn get(
        &mut self,
        src: Source,
        hint: SizeHint,
        max_cols: usize,
        base_cols: usize,
    ) -> Option<ImageAtom> {
        let key = match src {
            Source::Url(u) => hash(&("url", &self.base_dir, u)),
            Source::InlineSvg(s) => hash(&("svg", &self.base_dir, s)),
        };
        if !self.trees.contains_key(&key) {
            let tree = self.load(&src).map(Rc::new);
            self.trees.insert(key, tree);
        }
        let tree = self.trees.get(&key)?.clone()?;

        let (cw, ch) = self.cell;
        let size = tree.size();
        let (iw, ih) = (size.width(), size.height());
        if !(iw > 0.0 && ih > 0.0) || max_cols == 0 {
            return None;
        }
        let max_w = max_cols as f32 * cw;
        let screen_h = self.screen_rows as f32 * ch;
        let base_w = base_cols.min(max_cols) as f32 * cw;

        // Intended size in CSS pixels, honoring width/height attributes.
        let css = |d: Dim, full: f32, scale: f32| match d {
            Dim::Px(v) => v,
            Dim::Percent(p) => full * p / 100.0 / scale,
        };
        let scale = ch / CSS_PX_PER_CELL_ROW;
        let (w, h) = match (hint.width, hint.height) {
            (Some(w), Some(h)) => (css(w, base_w, scale), css(h, screen_h, scale)),
            (Some(w), None) => {
                let w = css(w, base_w, scale);
                (w, ih * w / iw)
            }
            (None, Some(h)) => {
                let h = css(h, screen_h, scale);
                (iw * h / ih, h)
            }
            (None, None) => (iw, ih),
        };
        let (mut tw, mut th) = (w * scale, h * scale);

        // Fit within the available width, then the height limit if there is
        // one. Without one, tall images scroll like the text around them.
        let mut width_limited = false;
        if tw > max_w {
            th *= max_w / tw;
            tw = max_w;
            width_limited = true;
        }
        if let Some(max_rows) = self.max_height.rows(self.screen_rows) {
            let max_h = max_rows as f32 * ch;
            if th > max_h {
                tw *= max_h / th;
                th = max_h;
                width_limited = false;
            }
        }
        if tw * th > MAX_PIXELS {
            let k = (MAX_PIXELS / (tw * th)).sqrt();
            tw *= k;
            th *= k;
            width_limited = false;
        }
        // Snap the height to a whole number of rows so images sit neatly in
        // the text grid. An image that fills the available width keeps its
        // size and is centered in the rows it needs instead.
        let rows_needed = ((th / ch - 0.01).ceil() as usize).max(1);
        let mut rows = ((th / ch).round() as usize).max(1);
        let k = rows as f32 * ch / th;
        if !width_limited && tw * k <= max_w + 0.5 {
            tw *= k;
            th *= k;
        } else {
            rows = rows_needed;
        }
        let cols = ((tw / cw).ceil() as usize).clamp(1, max_cols);

        if let Some(&id) = self.cache.get(&(key, cols, rows)) {
            return Some(ImageAtom { id, cols, rows });
        }
        let px_w = (cols as f32 * cw).round().max(1.0) as u32;
        let px_h = (rows as f32 * ch).round().max(1.0) as u32;
        let png = rasterize(
            &tree,
            px_w,
            px_h,
            tw.min(px_w as f32),
            th.min(px_h as f32),
            self.background,
        )?;
        let id = self.rendered.len();
        self.rendered.push(Rc::new(RenderedImage {
            png,
            cols,
            rows,
            px_w,
            px_h,
        }));
        self.cache.insert((key, cols, rows), id);
        Some(ImageAtom { id, cols, rows })
    }

    fn load(&mut self, src: &Source) -> Option<usvg::Tree> {
        let (bytes, dir) = match src {
            Source::InlineSvg(s) => (
                with_svg_namespace(s).into_bytes(),
                Some(self.base_dir.clone()),
            ),
            Source::Url(u) => self.fetch(u)?,
        };
        self.parse(bytes, dir)
    }

    fn fetch(&self, url: &str) -> Option<(Vec<u8>, Option<PathBuf>)> {
        let url = url.trim();
        if let Some(rest) = url.strip_prefix("data:") {
            return decode_data_url(rest).map(|b| (b, None));
        }
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            if !self.allow_remote {
                return None;
            }
            let out = std::process::Command::new("curl")
                .args([
                    "-fsSL",
                    "--max-time",
                    "10",
                    "--proto",
                    "=http,https",
                    "--proto-redir",
                    "=http,https",
                ])
                .args(["--max-filesize", &MAX_FILE_BYTES.to_string()])
                .arg(url)
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            return out.status.success().then_some((out.stdout, None));
        }
        if lower.contains("://") && !lower.starts_with("file://") {
            return None;
        }
        let path = url.strip_prefix("file://").unwrap_or(url);
        let path = path.split(['?', '#']).next()?;
        let path = percent_decode(path);
        let p = Path::new(&path);
        let full = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        };
        if std::fs::metadata(&full).ok()?.len() > MAX_FILE_BYTES {
            return None;
        }
        let bytes = std::fs::read(&full).ok()?;
        Some((bytes, full.parent().map(Path::to_path_buf)))
    }

    fn parse(&mut self, bytes: Vec<u8>, dir: Option<PathBuf>) -> Option<usvg::Tree> {
        let gz = bytes.starts_with(&[0x1f, 0x8b]);
        let bytes = if gz || looks_like_svg(&bytes) {
            bytes
        } else {
            wrap_raster(&bytes)?
        };
        let opt = usvg::Options {
            resources_dir: dir,
            fontdb: if gz || contains(&bytes, b"<text") || contains(&bytes, b"<tspan") {
                self.fonts()
            } else {
                Arc::new(usvg::fontdb::Database::new())
            },
            ..usvg::Options::default()
        };
        usvg::Tree::from_data(&bytes, &opt).ok()
    }

    /// System fonts, loaded the first time an image needs text.
    fn fonts(&mut self) -> Arc<usvg::fontdb::Database> {
        self.fontdb
            .get_or_insert_with(|| {
                let mut db = usvg::fontdb::Database::new();
                db.load_system_fonts();
                let has = |db: &usvg::fontdb::Database, name: &str| {
                    db.faces()
                        .any(|f| f.families.iter().any(|(n, _)| n == name))
                };
                let pick = |db: &usvg::fontdb::Database, names: &[&str]| {
                    names.iter().find(|n| has(db, n)).map(|n| n.to_string())
                };
                if !has(&db, "Arial")
                    && let Some(f) = pick(
                        &db,
                        &[
                            "DejaVu Sans",
                            "Noto Sans",
                            "Liberation Sans",
                            "Cantarell",
                            "Helvetica",
                        ],
                    )
                {
                    db.set_sans_serif_family(f);
                }
                if !has(&db, "Times New Roman")
                    && let Some(f) = pick(&db, &["DejaVu Serif", "Noto Serif", "Liberation Serif"])
                {
                    db.set_serif_family(f);
                }
                if !has(&db, "Courier New")
                    && let Some(f) = pick(
                        &db,
                        &["DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono"],
                    )
                {
                    db.set_monospace_family(f);
                }
                Arc::new(db)
            })
            .clone()
    }
}

fn hash<T: Hash>(t: &T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let b = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let start = b
        .iter()
        .position(|c| !c.is_ascii_whitespace())
        .unwrap_or(b.len());
    b[start..].starts_with(b"<")
}

/// Inline `<svg>` in HTML often omits the namespace, which XML parsing needs.
fn with_svg_namespace(svg: &str) -> String {
    let head_end = svg.find('>').unwrap_or(svg.len());
    if svg[..head_end].contains("xmlns=") {
        return svg.to_string();
    }
    let mut s = svg.to_string();
    s.insert_str(
        4,
        " xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"",
    );
    s
}

/// Raster images are drawn by wrapping them in a one-element SVG, so every
/// image goes through the same scaling path.
fn wrap_raster(bytes: &[u8]) -> Option<Vec<u8>> {
    use imagesize::ImageType;
    let mime = match imagesize::image_type(bytes).ok()? {
        ImageType::Png => "image/png",
        ImageType::Jpeg => "image/jpeg",
        ImageType::Gif => "image/gif",
        ImageType::Webp => "image/webp",
        _ => return None,
    };
    let size = imagesize::blob_size(bytes).ok()?;
    let (w, h) = (size.width, size.height);
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><image width="{w}" height="{h}" xlink:href="data:{mime};base64,{data}"/></svg>"#
        )
        .into_bytes(),
    )
}

fn decode_data_url(rest: &str) -> Option<Vec<u8>> {
    let (meta, data) = rest.split_once(',')?;
    if meta.split(';').any(|p| p.eq_ignore_ascii_case("base64")) {
        let clean: String = data.chars().filter(|c| !c.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD
            .decode(clean.as_bytes())
            .or_else(|_| {
                base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.trim_end_matches('='))
            })
            .ok()
    } else {
        Some(percent_decode(data).into_bytes())
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Render `tree` scaled to `draw_w`×`draw_h`, left-aligned and vertically
/// centered on a transparent canvas of exactly `canvas_w`×`canvas_h`.
fn rasterize(
    tree: &usvg::Tree,
    canvas_w: u32,
    canvas_h: u32,
    draw_w: f32,
    draw_h: f32,
    bg: Option<[u8; 3]>,
) -> Option<Vec<u8>> {
    let mut pixmap = tiny_skia::Pixmap::new(canvas_w, canvas_h)?;
    let oy = ((canvas_h as f32 - draw_h) / 2.0).max(0.0);
    if let Some([r, g, b]) = bg {
        let rect = tiny_skia::Rect::from_xywh(0.0, oy, draw_w, draw_h)?;
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(r, g, b, 255);
        pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
    }
    let size = tree.size();
    let ts = tiny_skia::Transform::from_row(
        draw_w / size.width(),
        0.0,
        0.0,
        draw_h / size.height(),
        0.0,
        oy,
    );
    resvg::render(tree, ts, &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

pub fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
    match h.len() {
        6 => Some([v(0, 2)?, v(2, 2)?, v(4, 2)?]),
        3 => Some([v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_rasterizes_svg() {
        let mut store = ImageStore::new(PathBuf::from("."), false, (10.0, 20.0), 30, None);
        let svg = r#"<svg width="200" height="95" viewBox="0 0 200 95"><rect width="200" height="95" fill="red"/></svg>"#;
        let atom = store
            .get(Source::InlineSvg(svg), SizeHint::default(), 80, 80)
            .unwrap();
        // 95 CSS px ≈ 5 rows of 19px; width follows the aspect ratio.
        assert_eq!(atom.rows, 5);
        assert_eq!(atom.cols, 22);
        let img = &store.rendered[atom.id];
        assert_eq!((img.px_w, img.px_h), (220, 100));
        assert!(img.png.starts_with(b"\x89PNG"));

        // Narrow space shrinks it; the same request hits the cache.
        let small = store
            .get(Source::InlineSvg(svg), SizeHint::default(), 10, 10)
            .unwrap();
        assert!(small.cols <= 10);
        let again = store
            .get(Source::InlineSvg(svg), SizeHint::default(), 10, 10)
            .unwrap();
        assert_eq!(small.id, again.id);
    }

    #[test]
    fn wide_images_may_exceed_the_text_width() {
        let mut store = ImageStore::new(PathBuf::from("."), false, (10.0, 20.0), 30, None);
        // 1900 CSS px at 20px rows is 200 cells wide at natural size.
        let svg = r#"<svg width="1900" height="190"><rect width="1900" height="190"/></svg>"#;
        let wide = store
            .get(Source::InlineSvg(svg), SizeHint::default(), 150, 80)
            .unwrap();
        assert_eq!(wide.cols, 150);
        // Percentages follow the text width, not the image limit.
        let half = SizeHint {
            width: Some(Dim::Percent(50.0)),
            height: None,
        };
        let atom = store.get(Source::InlineSvg(svg), half, 150, 80).unwrap();
        assert_eq!(atom.cols, 40);
    }

    #[test]
    fn tall_images_are_not_limited_to_the_screen() {
        let mut store = ImageStore::new(PathBuf::from("."), false, (10.0, 20.0), 30, None);
        // Shaped like a long architecture diagram: 1600×2923.
        let svg = r#"<svg width="1600" height="2923"><rect width="1600" height="2923"/></svg>"#;
        let atom = store
            .get(Source::InlineSvg(svg), SizeHint::default(), 150, 80)
            .unwrap();
        assert_eq!(atom.cols, 150);
        assert_eq!(atom.rows, 138); // 1500 × 2923 / 1600 = 2740.3 px, in 20 px rows
    }

    #[test]
    fn height_limits() {
        assert_eq!(MaxHeight::parse("60"), Ok(MaxHeight::Rows(60)));
        assert_eq!(MaxHeight::parse("100%"), Ok(MaxHeight::Percent(100.0)));
        assert_eq!(MaxHeight::parse(" 33.5 %"), Ok(MaxHeight::Percent(33.5)));
        assert_eq!(MaxHeight::parse("0"), Ok(MaxHeight::Unlimited));
        assert_eq!(MaxHeight::parse("0%"), Ok(MaxHeight::Unlimited));
        assert!(MaxHeight::parse("-5").is_err());
        assert!(MaxHeight::parse("tall").is_err());
        assert!(MaxHeight::parse("-5%").is_err());

        // On a 50-row terminal, 49 rows are visible at once.
        assert_eq!(MaxHeight::Percent(100.0).rows(50), Some(49));
        assert_eq!(MaxHeight::Percent(50.0).rows(50), Some(24));
        assert_eq!(MaxHeight::Percent(200.0).rows(50), Some(98));
        assert_eq!(MaxHeight::Percent(1.0).rows(50), Some(1));

        let svg = r#"<svg width="1600" height="2923"><rect width="1600" height="2923"/></svg>"#;
        let mut store = ImageStore::new(PathBuf::from("."), false, (10.0, 20.0), 50, None);
        store.max_height = MaxHeight::Rows(30);
        let atom = store
            .get(Source::InlineSvg(svg), SizeHint::default(), 150, 80)
            .unwrap();
        assert_eq!(atom.rows, 30);
        assert_eq!(atom.cols, 33); // 600 px tall keeps the aspect ratio: 328 px wide
        store.max_height = MaxHeight::Percent(100.0);
        let atom = store
            .get(Source::InlineSvg(svg), SizeHint::default(), 150, 80)
            .unwrap();
        assert_eq!(atom.rows, 49);

        // A limit taller than the image changes nothing.
        let wide = r#"<svg width="1900" height="190"><rect width="1900" height="190"/></svg>"#;
        store.max_height = MaxHeight::Rows(30);
        let atom = store
            .get(Source::InlineSvg(wide), SizeHint::default(), 150, 80)
            .unwrap();
        assert_eq!((atom.cols, atom.rows), (150, 8)); // 150 px tall, as with no limit
    }

    #[test]
    fn data_urls() {
        assert_eq!(
            decode_data_url("image/svg+xml,%3Csvg%3E").unwrap(),
            b"<svg>"
        );
        assert_eq!(
            decode_data_url("image/svg+xml;base64,PHN2Zz4=").unwrap(),
            b"<svg>"
        );
    }

    #[test]
    fn dims() {
        assert!(matches!(Dim::parse("200px"), Some(Dim::Px(v)) if v == 200.0));
        assert!(matches!(Dim::parse("50%"), Some(Dim::Percent(v)) if v == 50.0));
        assert!(Dim::parse("auto").is_none());
    }
}
