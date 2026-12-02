//! Git blame beside the line numbers, colored by how recent each commit is.

use editor_config::GutterType;
use editor_core::unicode::width::UnicodeWidthChar as _;
use theme::Theme;
use view::{
    document::PresentedDocument,
    graphics::{Color, Style},
    gutter::width,
    Editor, View,
};

use super::GutterFn;

/// Marks every line from a commit; its text appears on the first line of each run.
const MARKER: char = '▎';

pub(super) fn blame<'doc>(
    _editor: &'doc Editor,
    doc: PresentedDocument<'doc>,
    view: &View,
    theme: &Theme,
    _is_focused: bool,
) -> GutterFn<'doc> {
    let width = width(GutterType::Blame, view, doc);
    // Proposed edits renumber lines, so their blame would name the wrong commits.
    if width == 0 || !doc.is_live() {
        return Box::new(|_, _, _, _| None);
    }
    let source = doc.source();
    let format = view.gutters.blame.format.clone();
    let heat = Heat::new(theme);
    let mut previous: Option<&'doc vcs::LineBlame> = None;
    Box::new(move |line, _selected, first_visual_line, out| {
        let blame = u32::try_from(line)
            .ok()
            .and_then(|line| source.line_blame_details(line).ok());
        let Some(blame) = blame else {
            if first_visual_line {
                previous = None;
            }
            return None;
        };
        let starts_run = first_visual_line && !previous.is_some_and(|p| std::ptr::eq(p, blame));
        if first_visual_line {
            previous = Some(blame);
        }
        let text = if starts_run {
            blame.parse_format(&format)
        } else {
            String::new()
        };
        cell(out, &text, width);
        Some(heat.style(blame.recency()))
    })
}

/// Fill `width` columns with the marker, then `text` cut to fit with one
/// column left blank before the next gutter.
fn cell(out: &mut String, text: &str, width: usize) {
    out.push(MARKER);
    let columns = width.saturating_sub(2);
    let mut used = 0;
    let fits = text.chars().map(char_width).sum::<usize>() <= columns;
    for ch in text.chars().take_while(|_| columns > 0) {
        let ch = if ch.is_control() { ' ' } else { ch };
        let w = char_width(ch);
        let reserved = if fits { 0 } else { 1 };
        if used + w + reserved > columns {
            out.push('…');
            used += 1;
            break;
        }
        out.push(ch);
        used += w;
    }
    let pad = width.saturating_sub(1 + used);
    out.extend(std::iter::repeat_n(' ', pad));
}

fn char_width(ch: char) -> usize {
    if ch.is_control() {
        1
    } else {
        ch.width().unwrap_or(0)
    }
}

/// Styles between old and new commits. RGB colors blend by recency;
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

    fn style(&self, recency: f32) -> Style {
        let base = if recency >= 0.5 { self.new } else { self.old };
        match (self.old.fg, self.new.fg) {
            (Some(Color::Rgb(r0, g0, b0)), Some(Color::Rgb(r1, g1, b1))) => {
                let t = recency.clamp(0.0, 1.0);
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

    fn rendered(text: &str, width: usize) -> String {
        let mut out = String::new();
        cell(&mut out, text, width);
        out
    }

    #[test]
    fn cells_fill_their_width_and_cut_long_text() {
        assert_eq!(rendered("3d Ana", 10), "▎3d Ana   ");
        assert_eq!(rendered("12345678", 10), "▎12345678 ");
        assert_eq!(rendered("123456789", 10), "▎1234567… ");
        assert_eq!(rendered("", 4), "▎   ");
        assert_eq!(rendered("abc", 1), "▎");
        assert_eq!(rendered("abc", 2), "▎ ");
        assert_eq!(rendered("a\nb", 6), "▎a b  ");
    }

    #[test]
    fn wide_characters_are_measured_by_display_width() {
        let cut = rendered("日本語のコミット", 8);
        assert_eq!(cut, "▎日本…  ");
        let fits = rendered("日本", 8);
        assert_eq!(fits, "▎日本   ");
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
