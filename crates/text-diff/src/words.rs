//! Changed words between a removed line and the added line that replaced it.

use std::ops::Range;

use gix_imara_diff::{Algorithm, Diff, InternedInput};

/// Changed UTF-8 byte ranges on each side of a line pair.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct WordChanges {
    pub before: Vec<Range<usize>>,
    pub after: Vec<Range<usize>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Other,
}

fn class(ch: char) -> Class {
    if ch.is_alphanumeric() || ch == '_' {
        Class::Word
    } else if ch.is_whitespace() {
        Class::Space
    } else {
        Class::Other
    }
}

/// Runs of identifier characters, runs of whitespace, and single other characters.
fn tokens(line: &str) -> Vec<Range<usize>> {
    let mut tokens: Vec<Range<usize>> = Vec::new();
    let mut previous = Class::Other;
    for (start, ch) in line.char_indices() {
        let current = class(ch);
        let end = start + ch.len_utf8();
        match tokens.last_mut() {
            Some(token) if current != Class::Other && current == previous => token.end = end,
            _ => tokens.push(start..end),
        }
        previous = current;
    }
    tokens
}

fn visible(text: &str) -> usize {
    text.chars().filter(|ch| !ch.is_whitespace()).count()
}

/// `None` when nothing changed or most visible text changed: whole-line emphasis says enough.
pub(crate) fn compare(before: &str, after: &str) -> Option<WordChanges> {
    let old = tokens(before);
    let new = tokens(after);
    let mut input = InternedInput::default();
    input.update_before(old.iter().map(|token| &before[token.clone()]));
    input.update_after(new.iter().map(|token| &after[token.clone()]));
    // Myers finds the fewest changed words, as gix-imara-diff's own word diff does.
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    diff.postprocess_no_heuristic(&input);
    let span = |tokens: &[Range<usize>], hunk: Range<u32>| {
        (!hunk.is_empty())
            .then(|| tokens[hunk.start as usize].start..tokens[hunk.end as usize - 1].end)
    };
    let mut changes = WordChanges::default();
    for hunk in diff.hunks() {
        changes.before.extend(span(&old, hunk.before));
        changes.after.extend(span(&new, hunk.after));
    }
    let marked = |line: &str, ranges: &[Range<usize>]| -> usize {
        ranges
            .iter()
            .map(|range| visible(&line[range.clone()]))
            .sum()
    };
    let changed = marked(before, &changes.before) + marked(after, &changes.after);
    let total = visible(before) + visible(after);
    (changed * 2 <= total && !(changes.before.is_empty() && changes.after.is_empty()))
        .then_some(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked<'a>(before: &'a str, after: &'a str) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
        compare(before, after).map(|changes| {
            (
                changes
                    .before
                    .into_iter()
                    .map(|range| &before[range])
                    .collect(),
                changes
                    .after
                    .into_iter()
                    .map(|range| &after[range])
                    .collect(),
            )
        })
    }

    #[test]
    fn marks_only_the_changed_words() {
        assert_eq!(
            marked("let count = total + 1;", "let count = total + 2;"),
            Some((vec!["1"], vec!["2"]))
        );
        assert_eq!(
            marked("    call(first);", "    call(first, second);"),
            Some((vec![], vec![", second"]))
        );
    }

    #[test]
    fn identifiers_are_whole_words_and_punctuation_stands_alone() {
        assert_eq!(
            marked("self.old_name.field", "self.new_name.field"),
            Some((vec!["old_name"], vec!["new_name"]))
        );
        assert_eq!(marked("a.b.c.d", "a.b,c.d"), Some((vec!["."], vec![","])));
    }

    #[test]
    fn whitespace_changes_are_marked() {
        assert_eq!(marked("a = b", "a  = b"), Some((vec![" "], vec!["  "])));
    }

    #[test]
    fn multibyte_words_are_marked_on_char_boundaries() {
        assert_eq!(
            marked("let λ = \"🚀ž\"; // kept", "let λ = \"🌍ť\"; // kept"),
            Some((vec!["🚀ž"], vec!["🌍ť"]))
        );
    }

    #[test]
    fn mostly_rewritten_and_identical_lines_keep_whole_line_emphasis() {
        assert_eq!(marked("return value;", "break;"), None);
        assert_eq!(marked("            return a;", "            break;"), None);
        assert_eq!(marked("same", "same"), None);
        assert_eq!(marked("", ""), None);
    }
}
