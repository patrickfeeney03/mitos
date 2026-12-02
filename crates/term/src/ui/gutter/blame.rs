//! Git blame beside the line numbers, colored by how new each commit is
//! compared with the rest of its file.
//!
//! Each row reads `␠author␠␠␠␠age␠▎`: names in the line-number color, the age
//! and bar in the commit's color. Only the first row of a commit's run shows
//! text, and a run whose text matches the run above shows only its bar.
//! Which rows show text depends only on the file and the scroll position, so
//! moving the cursor never changes the column's shape.

use editor_config::GutterType;
use editor_core::unicode::width::UnicodeWidthChar as _;
use stdx::rope::RopeExt as _;
use theme::Theme;
use view::{
    document::PresentedDocument,
    graphics::{Color, Style},
    gutter::width,
    View,
};

use super::{RowFn, RowStyle};

/// Drawn on every row of a commit, beside the code it describes.
const BAR: char = '▎';

pub(super) fn blame<'doc>(doc: PresentedDocument<'doc>, view: &View, theme: &Theme) -> RowFn<'doc> {
    let width = width(GutterType::Blame, view, doc);
    // Proposed edits renumber lines, so their blame would name the wrong commits.
    if width == 0 || !doc.is_live() {
        return Box::new(|_, _, _, _| None);
    }
    let source = doc.source();
    let config = &view.gutters.blame;
    let (left_format, right_format) = (config.format.clone(), config.format_right.clone());
    let heat = Heat::new(theme);
    let names = theme.get("ui.linenr");
    let names_selected = theme.get("ui.linenr.selected");
    let text = doc.text();
    let cursor_line =
        text.char_to_line_idx(doc.selection(view.id).primary().cursor(text.slice(..)));
    let cursor_commit = u32::try_from(cursor_line)
        .ok()
        .and_then(|line| source.line_blame_details(line).ok());

    let mut previous: Option<&'doc vcs::LineBlame> = None;
    let mut shown: Option<(String, String)> = None;
    Box::new(move |line, _selected, first_visual_line, out| {
        let blame = u32::try_from(line)
            .ok()
            .and_then(|line| source.line_blame_details(line).ok());
        let Some(blame) = blame else {
            if first_visual_line {
                previous = None;
                shown = None;
            }
            return None;
        };
        let accent = heat.style(blame.heat());
        let starts_run = first_visual_line && !previous.is_some_and(|p| std::ptr::eq(p, blame));
        if first_visual_line {
            previous = Some(blame);
        }
        if starts_run {
            let annotation = (
                blame.parse_format(&left_format),
                blame.parse_format(&right_format),
            );
            if shown.as_ref() != Some(&annotation) {
                let current = cursor_commit.is_some_and(|commit| std::ptr::eq(commit, blame));
                let split = annotated(out, &annotation.0, &annotation.1, width);
                shown = Some(annotation);
                return Some(RowStyle {
                    style: if current { names_selected } else { names },
                    accent: Some((split, accent)),
                });
            }
        }
        bar_only(out, width);
        Some(accent.into())
    })
}

/// Write a full row and return the byte offset where the accented part starts.
fn annotated(out: &mut String, left: &str, right: &str, width: usize) -> usize {
    let start = out.len();
    if width < 3 {
        bar_only(out, width);
        return start;
    }
    // One blank column each before the text and before the bar.
    let columns = width - 3;
    out.push(' ');
    let right_width = text_width(right).min(columns);
    let gap = usize::from(right_width > 0 && !left.is_empty());
    let left_width = fit(out, left, columns.saturating_sub(right_width + gap));
    out.extend(std::iter::repeat_n(' ', columns - left_width - right_width));
    let split = out.len() - start;
    fit(out, right, right_width);
    out.push(' ');
    out.push(BAR);
    split
}

fn bar_only(out: &mut String, width: usize) {
    if width > 0 {
        out.extend(std::iter::repeat_n(' ', width - 1));
        out.push(BAR);
    }
}

/// Append `text` cut to `columns`, ending in `…` when cut. Returns the columns used.
fn fit(out: &mut String, text: &str, columns: usize) -> usize {
    let fits = text_width(text) <= columns;
    let mut used = 0;
    for ch in text.chars().take_while(|_| columns > 0) {
        let ch = if ch.is_control() { ' ' } else { ch };
        let width = ch.width().unwrap_or(0);
        let reserved = usize::from(!fits);
        if used + width + reserved > columns {
            out.push('…');
            return used + 1;
        }
        out.push(ch);
        used += width;
    }
    used
}

fn text_width(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            if ch.is_control() {
                1
            } else {
                ch.width().unwrap_or(0)
            }
        })
        .sum()
}

/// Styles between a file's oldest and newest commits. RGB colors blend;
/// terminal palette colors switch halfway.
struct Heat {
    old: Style,
    new: Style,
}

impl Heat {
    fn new(theme: &Theme) -> Self {
        let foreground = |scope: &str| match theme.get(scope).fg {
            Some(color) => Style::default().fg(color),
            None => Style::default(),
        };
        Self {
            new: theme
                .try_get_exact("ui.gutter.blame.new")
                .unwrap_or_else(|| foreground("diff.plus")),
            old: theme
                .try_get_exact("ui.gutter.blame.old")
                .unwrap_or_else(|| foreground("ui.linenr")),
        }
    }

    fn style(&self, heat: f32) -> Style {
        let base = if heat >= 0.5 { self.new } else { self.old };
        match (self.old.fg, self.new.fg) {
            (Some(Color::Rgb(r0, g0, b0)), Some(Color::Rgb(r1, g1, b1))) => {
                let t = heat.clamp(0.0, 1.0);
                let mix = |old: u8, new: u8| {
                    (f32::from(old) + (f32::from(new) - f32::from(old)) * t).round() as u8
                };
                base.fg(Color::Rgb(mix(r0, r1), mix(g0, g1), mix(b0, b1)))
            }
            _ => base,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(left: &str, right: &str, width: usize) -> (String, String) {
        let mut out = String::new();
        let split = annotated(&mut out, left, right, width);
        let (head, tail) = out.split_at(split);
        (head.to_owned(), tail.to_owned())
    }

    #[test]
    fn names_align_left_and_ages_align_right_beside_the_bar() {
        assert_eq!(row("Ana", "3d", 12), (" Ana    ".into(), "3d ▎".into()));
        assert_eq!(row("Ana", "12mo", 12), (" Ana  ".into(), "12mo ▎".into()));
        assert_eq!(row("", "3d", 8), ("    ".into(), "3d ▎".into()));
        assert_eq!(row("Ana", "", 8), (" Ana  ".into(), " ▎".into()));
    }

    #[test]
    fn long_names_are_cut_and_ages_are_kept() {
        assert_eq!(
            row("Patrick Feeney", "1w", 14),
            (" Patrick… ".into(), "1w ▎".into())
        );
        assert_eq!(
            row("日本語のコミット", "3d", 12),
            (" 日本…  ".into(), "3d ▎".into())
        );
        assert_eq!(row("a\nb", "", 8), (" a b  ".into(), " ▎".into()));
        assert_eq!(row("Ana", "3d", 2), (String::new(), " ▎".into()));
        assert_eq!(row("Ana", "3d", 3), (" ".into(), " ▎".into()));
    }

    #[test]
    fn continuation_rows_show_only_the_bar() {
        let mut out = String::new();
        bar_only(&mut out, 5);
        assert_eq!(out, "    ▎");
        out.clear();
        bar_only(&mut out, 0);
        assert_eq!(out, "");
    }

    #[test]
    fn rgb_colors_blend_and_palette_colors_switch_halfway() {
        let heat = Heat {
            old: Style::default().fg(Color::Rgb(0, 0, 0)),
            new: Style::default().fg(Color::Rgb(200, 100, 50)),
        };
        assert_eq!(heat.style(0.0).fg, Some(Color::Rgb(0, 0, 0)));
        assert_eq!(heat.style(1.0).fg, Some(Color::Rgb(200, 100, 50)));
        assert_eq!(heat.style(0.5).fg, Some(Color::Rgb(100, 50, 25)));
        let palette = Heat {
            old: Style::default().fg(Color::Gray),
            new: Style::default().fg(Color::Green),
        };
        assert_eq!(palette.style(0.49).fg, Some(Color::Gray));
        assert_eq!(palette.style(0.5).fg, Some(Color::Green));
    }
}
