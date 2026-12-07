//! Documents and the links between them.

use crate::image::percent_decode;
use crate::text::has_scheme;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// A loaded markdown document.
pub struct Page {
    /// Shown in the pager's status bar.
    pub title: String,
    /// Relative links and image paths are resolved against this.
    pub dir: PathBuf,
    pub source: String,
}

impl Page {
    pub fn new(title: String, dir: PathBuf, text: &str) -> Page {
        Page {
            title,
            dir,
            source: sanitize(text),
        }
    }

    /// Load a markdown file, or the README of a directory.
    pub fn load(path: &Path) -> Result<Page> {
        let file = if path.is_dir() {
            find_readme(path).with_context(|| format!("no README in {}", path.display()))?
        } else {
            path.to_path_buf()
        };
        let bytes = std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
        let dir = match file.parent().filter(|d| !d.as_os_str().is_empty()) {
            Some(d) => d.to_path_buf(),
            None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        Ok(Page::new(
            display_path(&file),
            dir,
            &String::from_utf8_lossy(&bytes),
        ))
    }
}

/// A short name for `path`: relative to the current directory when it is
/// inside it, with `.` and `..` worked out.
pub fn display_path(path: &Path) -> String {
    use std::path::Component;
    let path = match std::env::current_dir() {
        Ok(cwd) => path.strip_prefix(&cwd).unwrap_or(path),
        Err(_) => path,
    };
    let mut out: Vec<Component> = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if matches!(out.last(), Some(Component::Normal(_))) => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out.iter()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}

pub fn find_readme(dir: &Path) -> Option<PathBuf> {
    let names = [
        "readme.md",
        "readme.markdown",
        "readme.mdown",
        "readme.mkd",
        "readme.txt",
        "readme",
    ];
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    names.iter().find_map(|want| {
        entries
            .iter()
            .find(|p| {
                p.is_file()
                    && p.file_name()
                        .is_some_and(|n| n.to_string_lossy().to_lowercase() == *want)
            })
            .cloned()
    })
}

/// Drop control characters so a document cannot smuggle escape sequences
/// to the terminal.
fn sanitize(s: &str) -> String {
    s.chars()
        .filter(|&c| matches!(c, '\n' | '\t' | '\r') || !c.is_control())
        .collect()
}

fn is_markdown(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "md" | "markdown" | "mdown" | "mkd" | "mkdn" | "mdwn" | "mdtxt" | "mdtext" | "mdx"
    )
}

/// Where a link leads, from the point of view of the pager.
#[derive(Debug, PartialEq)]
pub enum Target {
    /// A heading in the current document.
    Anchor(String),
    /// Another markdown document, and optionally a heading in it.
    Page(PathBuf, Option<String>),
    /// Something dmv does not open: a web page, a mail address…
    External(String),
    /// A local file that is not markdown.
    NotMarkdown(PathBuf),
    Missing(PathBuf),
}

/// Work out what `url`, found in a document in `dir`, points at.
pub fn resolve(url: &str, dir: &Path) -> Target {
    let url = url.trim();
    if let Some(frag) = url.strip_prefix('#') {
        return Target::Anchor(percent_decode(frag));
    }
    let local = match url.strip_prefix("file://") {
        // file:///abs/path, or file://localhost/abs/path
        Some(rest) => rest.strip_prefix("localhost").unwrap_or(rest),
        None if has_scheme(url) => return Target::External(url.to_string()),
        None => url,
    };
    let (path, frag) = match local.split_once('#') {
        Some((p, f)) => (p, Some(percent_decode(f)).filter(|f| !f.is_empty())),
        None => (local, None),
    };
    let path = path.split('?').next().unwrap_or("");
    let path = PathBuf::from(percent_decode(path));
    let full = if path.is_absolute() {
        path
    } else {
        dir.join(path)
    };
    if full.is_dir() {
        return match find_readme(&full) {
            Some(readme) => Target::Page(readme, frag),
            None => Target::Missing(full),
        };
    }
    if !full.exists() {
        return Target::Missing(full);
    }
    if is_markdown(&full) {
        Target::Page(full, frag)
    } else {
        Target::NotMarkdown(full)
    }
}

/// GitHub-style heading anchor: lowercase, punctuation dropped, spaces
/// become hyphens.
pub fn slugify(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            // Combining marks belong to the letter before them.
            c if unicode_width::UnicodeWidthChar::width(c) == Some(0) && !c.is_control() => Some(c),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_paths() {
        assert_eq!(display_path(Path::new("docs/../README.md")), "README.md");
        assert_eq!(display_path(Path::new("./a/./b.md")), "a/b.md");
        assert_eq!(display_path(Path::new("../x/../y.md")), "../y.md");
        let here = std::env::current_dir().unwrap().join("docs/guide.md");
        assert_eq!(display_path(&here), "docs/guide.md");
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Getting started"), "getting-started");
        assert_eq!(slugify("What's new in `v2.0`?"), "whats-new-in-v20");
        assert_eq!(slugify("Über – Größe"), "über--größe");
    }

    #[test]
    fn resolves_links() {
        let dir = std::env::temp_dir().join(format!("dmv-page-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("docs/sub")).unwrap();
        std::fs::write(dir.join("docs/guide.md"), "# Guide\n").unwrap();
        std::fs::write(dir.join("docs/sub/README.md"), "# Sub\n").unwrap();
        std::fs::write(dir.join("logo.svg"), "<svg/>").unwrap();

        assert_eq!(resolve("#usage", &dir), Target::Anchor("usage".into()));
        assert_eq!(
            resolve("docs/guide.md", &dir),
            Target::Page(dir.join("docs/guide.md"), None)
        );
        assert_eq!(
            resolve("docs/guide.md#getting%20started", &dir),
            Target::Page(dir.join("docs/guide.md"), Some("getting started".into()))
        );
        assert_eq!(
            resolve("docs/sub/", &dir),
            Target::Page(dir.join("docs/sub/README.md"), None)
        );
        assert_eq!(
            resolve("logo.svg", &dir),
            Target::NotMarkdown(dir.join("logo.svg"))
        );
        assert_eq!(
            resolve("nope.md", &dir),
            Target::Missing(dir.join("nope.md"))
        );
        assert_eq!(
            resolve("https://example.com/a.md", &dir),
            Target::External("https://example.com/a.md".into())
        );
        let abs = format!("file://{}", dir.join("docs/guide.md").display());
        assert_eq!(
            resolve(&abs, &dir),
            Target::Page(dir.join("docs/guide.md"), None)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
