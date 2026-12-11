//! Writing rendered lines to a terminal, placing images as we go.

use crate::image::RenderedImage;
use crate::kitty;
use crate::text::{ImgCell, Line};
use std::collections::HashSet;
use std::fmt::Write;
use std::hash::{BuildHasher, Hasher};
use std::rc::Rc;

/// Produce the final output.
///
/// With `use_images`, an image is drawn once its rows have been printed (so
/// the terminal has already scrolled to make room for it): we save the
/// cursor, hop up to where the image starts, place it without moving the
/// cursor, and hop back. That hop must stay on screen, so an image taller
/// than the screen (`screen_rows`) is placed as a series of strips, each a
/// slice of one transmitted image.
pub fn format(
    lines: &[Line],
    images: &[Rc<RenderedImage>],
    use_images: bool,
    screen_rows: Option<usize>,
) -> String {
    let strip = screen_rows.map_or(20, |r| r.saturating_sub(1)).max(1);
    // Rows of `c`'s image drawn by the strip that starts at `c`, if one does.
    let strip_at = |c: &ImgCell| {
        let rows = images[c.id].rows;
        c.row.is_multiple_of(strip).then(|| strip.min(rows - c.row))
    };
    // Images split into strips are sent once, under an id unlikely to clash
    // with anything else on screen or in the scrollback.
    let id_base = {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        (h.finish() as u32 % 0x3fff_0000) + 0x1_0000
    };
    let mut sent: HashSet<usize> = HashSet::new();

    let mut out = String::new();
    let mut i = 0;
    while i < lines.len() {
        let starts = use_images && lines[i].images.iter().any(|c| strip_at(c).is_some());
        if !starts {
            out.push_str(&lines[i].text);
            out.push('\n');
            i += 1;
            continue;
        }
        // The group runs until every strip started within it has ended.
        let mut end = i + 1;
        let mut j = i;
        while j < end.min(lines.len()) {
            for rows in lines[j].images.iter().filter_map(strip_at) {
                end = end.max(j + rows);
            }
            j += 1;
        }
        let end = end.min(lines.len());
        for (k, line) in lines.iter().enumerate().take(end).skip(i) {
            out.push_str(&line.text);
            if k + 1 < end {
                out.push('\n');
            }
        }
        out.push_str("\x1b7");
        for (k, line) in lines.iter().enumerate().take(end).skip(i) {
            for c in &line.images {
                let Some(rows) = strip_at(c) else { continue };
                let img = &images[c.id];
                let up = end - 1 - k;
                if up > 0 {
                    let _ = write!(out, "\x1b[{up}A");
                }
                let _ = write!(out, "\x1b[{}G", c.col + 1);
                if img.rows <= strip {
                    kitty::transmit_and_place(&mut out, &img.png, img.cols, img.rows);
                } else {
                    let id = id_base + c.id as u32;
                    if sent.insert(c.id) {
                        kitty::transmit(&mut out, &img.png, id, kitty::Replies::None);
                    }
                    let px = |r: usize| (r as u64 * img.px_h as u64 / img.rows as u64) as u32;
                    let (y0, y1) = (px(c.row), px(c.row + rows));
                    kitty::place(
                        &mut out,
                        id,
                        y0,
                        img.px_w,
                        y1 - y0,
                        img.cols,
                        rows,
                        kitty::Replies::None,
                    );
                }
                out.push_str("\x1b8");
            }
        }
        out.push('\n');
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_lines(id: usize, rows: usize) -> Vec<Line> {
        (0..rows)
            .map(|row| Line {
                text: "    ".into(),
                width: 4,
                images: vec![ImgCell { id, col: 2, row }],
                ..Line::default()
            })
            .collect()
    }

    #[test]
    fn short_images_are_sent_and_placed_in_one_go() {
        let img = Rc::new(RenderedImage {
            png: vec![1, 2, 3],
            cols: 4,
            rows: 3,
            px_w: 40,
            px_h: 60,
        });
        let out = format(&image_lines(0, 3), &[img], true, Some(24));
        assert_eq!(out.matches("a=T").count(), 1);
        assert!(out.contains("\x1b7\x1b[2A\x1b[3G\x1b_Ga=T"));
        assert_eq!(out.matches('\n').count(), 3);
    }

    #[test]
    fn tall_images_are_placed_in_strips() {
        let img = Rc::new(RenderedImage {
            png: vec![1, 2, 3],
            cols: 4,
            rows: 25,
            px_w: 40,
            px_h: 500,
        });
        let out = format(&image_lines(0, 25), &[img], true, Some(11));
        // Sent once, then shown as strips of 10, 10 and 5 rows.
        assert_eq!(out.matches("a=t").count(), 1);
        assert_eq!(out.matches("a=T").count(), 0);
        let strips: Vec<&str> = out
            .match_indices("a=p")
            .map(|(p, _)| &out[p..p + out[p..].find('\x1b').unwrap()])
            .collect();
        assert_eq!(strips.len(), 3);
        assert!(strips[0].contains("y=0,w=40,h=200,c=4,r=10,"));
        assert!(strips[1].contains("y=200,w=40,h=200,c=4,r=10,"));
        assert!(strips[2].contains("y=400,w=40,h=100,c=4,r=5,"));
        // Each strip hops back up at most 9 rows: always on screen.
        assert!(out.contains("\x1b[9A") && !out.contains("\x1b[10A"));
        assert_eq!(out.matches('\n').count(), 25);
    }
}
