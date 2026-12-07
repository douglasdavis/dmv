//! Table layout: fit columns into the available width, wrap cell text
//! inside its row, and draw borders.

use crate::style::Style;
use crate::text::{Align, Inline, Line, Painter, measure, wrap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum TableStyle {
    /// Box with rounded corners
    Rounded,
    /// Box with square corners
    Square,
    /// Inner lines only, like glow
    Minimal,
    /// Plain ASCII characters
    Ascii,
}

struct Glyphs {
    h: &'static str,
    v: &'static str,
    top: [&'static str; 3],
    mid: [&'static str; 3],
    bottom: [&'static str; 3],
}

fn glyphs(style: TableStyle) -> Glyphs {
    match style {
        TableStyle::Rounded => Glyphs {
            h: "─",
            v: "│",
            top: ["╭", "┬", "╮"],
            mid: ["├", "┼", "┤"],
            bottom: ["╰", "┴", "╯"],
        },
        TableStyle::Square | TableStyle::Minimal => Glyphs {
            h: "─",
            v: "│",
            top: ["┌", "┬", "┐"],
            mid: ["├", "┼", "┤"],
            bottom: ["└", "┴", "┘"],
        },
        TableStyle::Ascii => Glyphs {
            h: "-",
            v: "|",
            top: ["+", "+", "+"],
            mid: ["+", "+", "+"],
            bottom: ["+", "+", "+"],
        },
    }
}

pub struct Row {
    pub header: bool,
    pub cells: Vec<Vec<Inline>>,
}

/// Columns taken by borders and padding for `n` columns.
pub fn overhead(n: usize, style: TableStyle) -> usize {
    match style {
        TableStyle::Minimal => (3 * n).saturating_sub(1),
        _ => 3 * n + 1,
    }
}

pub fn render(
    rows: &[Row],
    aligns: &[Align],
    width: usize,
    style: TableStyle,
    painter: &Painter,
    border: Style,
) -> Vec<Line> {
    let n = rows
        .iter()
        .map(|r| r.cells.len())
        .max()
        .unwrap_or(0)
        .max(aligns.len())
        .max(1);
    let avail = width.saturating_sub(overhead(n, style));

    let mut mins = vec![0; n];
    let mut maxs = vec![0; n];
    for row in rows {
        for (c, cell) in row.cells.iter().enumerate() {
            let (lo, hi) = measure(cell);
            mins[c] = mins[c].max(lo);
            maxs[c] = maxs[c].max(hi);
        }
    }
    let widths = fit_widths(&mins, &maxs, avail);

    // Wrap every cell to its column; a row is as tall as its tallest cell.
    let cells: Vec<Vec<Vec<Line>>> = rows
        .iter()
        .map(|row| {
            (0..n)
                .map(|c| {
                    let content = row.cells.get(c).map(Vec::as_slice).unwrap_or(&[]);
                    let mut lines = if content.is_empty() {
                        Vec::new()
                    } else {
                        wrap(content, widths[c], painter)
                    };
                    let align = aligns.get(c).copied().unwrap_or(Align::Left);
                    for l in &mut lines {
                        l.align(widths[c], align);
                    }
                    lines
                })
                .collect()
        })
        .collect();

    // When any body row wraps, rule lines between rows keep them apart.
    let separate_rows = rows
        .iter()
        .zip(&cells)
        .any(|(r, c)| !r.header && c.iter().any(|l| l.len() > 1));
    let g = glyphs(style);
    let outer = style != TableStyle::Minimal;
    let rule = |[l, m, r]: [&str; 3]| {
        let mut s = String::new();
        if outer {
            s.push_str(l);
        }
        for (c, w) in widths.iter().enumerate() {
            if c > 0 {
                s.push_str(m);
            }
            s.push_str(&g.h.repeat(w + 2));
        }
        if outer {
            s.push_str(r);
        }
        painter.styled(&s, border)
    };
    let bar = painter.styled(g.v, border);

    let mut out = Vec::new();
    if outer {
        out.push(rule(g.top));
    }
    let header_rows = rows.iter().take_while(|r| r.header).count();
    for (i, (row, cells)) in rows.iter().zip(&cells).enumerate() {
        if i > 0 && (i == header_rows || (separate_rows && !row.header)) {
            out.push(rule(g.mid));
        }
        let height = cells.iter().map(Vec::len).max().unwrap_or(0).max(1);
        for k in 0..height {
            let mut line = Line::blank();
            if outer {
                line.append(&bar);
            }
            for (c, cell) in cells.iter().enumerate() {
                if c > 0 {
                    line.append(&bar);
                }
                line.append(&Line::spaces(1));
                match cell.get(k) {
                    Some(l) => line.append(l),
                    None => line.append(&Line::spaces(widths[c])),
                }
                line.append(&Line::spaces(1));
            }
            if outer {
                line.append(&bar);
            }
            out.push(line);
        }
    }
    if outer {
        out.push(rule(g.bottom));
    }
    out
}

/// Choose column widths summing to at most `avail`.
///
/// If everything fits, columns get their natural width. Otherwise, columns
/// that fit within an even share keep their natural width (so short columns
/// never wrap needlessly), and the long ones split what is left in
/// proportion to their natural width, never below their longest word. Only
/// when even the longest words cannot fit are words broken.
pub fn fit_widths(mins: &[usize], maxs: &[usize], avail: usize) -> Vec<usize> {
    let n = maxs.len();
    let max: Vec<usize> = maxs.iter().map(|&m| m.max(1)).collect();
    let min: Vec<usize> = mins
        .iter()
        .zip(&max)
        .map(|(&lo, &hi)| lo.clamp(1, hi))
        .collect();
    if max.iter().sum::<usize>() <= avail {
        return max;
    }
    if min.iter().sum::<usize>() >= avail {
        return share_evenly(&min, avail);
    }

    let mut width = vec![0; n];
    let mut fixed = vec![false; n];
    let mut remaining = avail;
    let free = |fixed: &[bool]| (0..n).filter(|&c| !fixed[c]).collect::<Vec<_>>();

    // Short columns keep their natural width.
    loop {
        let open = free(&fixed);
        if open.is_empty() {
            return width;
        }
        let share = remaining / open.len();
        let min_rest: usize = open.iter().map(|&c| min[c]).sum();
        let mut changed = false;
        for &c in &open {
            if max[c] <= share && remaining >= max[c] + (min_rest - min[c]) {
                width[c] = max[c];
                fixed[c] = true;
                remaining -= max[c];
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }

    // Long columns share the rest in proportion to their natural width.
    loop {
        let open = free(&fixed);
        if open.is_empty() {
            return width;
        }
        let total: usize = open.iter().map(|&c| max[c]).sum();
        let share = |c: usize| remaining as f64 * max[c] as f64 / total as f64;
        let forced: Vec<usize> = open
            .iter()
            .copied()
            .filter(|&c| min[c] as f64 >= share(c))
            .collect();
        if forced.is_empty() {
            let mut given = 0;
            let mut fracs = Vec::new();
            for &c in &open {
                let s = share(c);
                width[c] = s.floor() as usize;
                given += width[c];
                fracs.push((s - s.floor(), c));
            }
            fracs.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, c) in fracs.into_iter().take(remaining - given) {
                width[c] += 1;
            }
            return width;
        }
        for c in forced {
            width[c] = min[c];
            fixed[c] = true;
            remaining -= min[c];
        }
    }
}

/// Split `avail` evenly, giving no column more than `cap`, at least 1 each.
fn share_evenly(cap: &[usize], avail: usize) -> Vec<usize> {
    let n = cap.len();
    let mut width = vec![0; n];
    let mut open: Vec<usize> = (0..n).collect();
    let mut remaining = avail;
    loop {
        if open.is_empty() {
            break;
        }
        let share = remaining / open.len();
        let (done, rest): (Vec<usize>, Vec<usize>) = open.iter().partition(|&&c| cap[c] <= share);
        if done.is_empty() {
            let extra = remaining - share * open.len();
            for (i, &c) in open.iter().enumerate() {
                width[c] = share + (i < extra) as usize;
            }
            break;
        }
        for c in done {
            width[c] = cap[c];
            remaining -= cap[c];
        }
        open = rest;
    }
    width.into_iter().map(|w| w.max(1)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::strip_ansi;

    #[test]
    fn natural_widths_when_they_fit() {
        assert_eq!(fit_widths(&[3, 4], &[10, 20], 40), vec![10, 20]);
    }

    #[test]
    fn short_columns_are_not_squeezed() {
        let w = fit_widths(&[6, 10], &[16, 200], 60);
        assert_eq!(w, vec![16, 44]);
    }

    #[test]
    fn respects_longest_words() {
        let w = fit_widths(&[5, 30, 5], &[100, 30, 100], 70);
        assert_eq!(w.iter().sum::<usize>(), 70);
        assert!(w[1] >= 30);
    }

    #[test]
    fn breaks_words_when_nothing_fits() {
        let w = fit_widths(&[20, 20], &[20, 40], 30);
        assert_eq!(w.iter().sum::<usize>(), 30);
    }

    #[test]
    fn wraps_cells_within_rows() {
        let p = Painter::new(false, false);
        let t = |s: &str| vec![Inline::Text(s.into(), Style::new())];
        let rows = vec![
            Row {
                header: true,
                cells: vec![t("Name"), t("Description")],
            },
            Row {
                header: false,
                cells: vec![t("dmv"), t("renders markdown in the terminal with images")],
            },
            Row {
                header: false,
                cells: vec![
                    t("x"),
                    vec![
                        Inline::Text("a".into(), Style::new()),
                        Inline::Break,
                        Inline::Text("b".into(), Style::new()),
                    ],
                ],
            },
        ];
        let lines = render(
            &rows,
            &[Align::Left, Align::Left],
            30,
            TableStyle::Rounded,
            &p,
            Style::new(),
        );
        let text: Vec<String> = lines.iter().map(|l| strip_ansi(&l.text)).collect();
        assert!(text.iter().all(|l| l.chars().count() <= 30), "{text:#?}");
        assert_eq!(text[0], "╭──────┬─────────────────────╮");
        assert_eq!(text[1], "│ Name │ Description         │");
        assert_eq!(text[3], "│ dmv  │ renders markdown in │");
        assert_eq!(text[4], "│      │ the terminal with   │");
        assert_eq!(text[5], "│      │ images              │");
        assert_eq!(text[6], "├──────┼─────────────────────┤");
        assert_eq!(text[7], "│ x    │ a                   │");
        assert_eq!(text[8], "│      │ b                   │");
        assert_eq!(text[9], "╰──────┴─────────────────────╯");
    }
}
