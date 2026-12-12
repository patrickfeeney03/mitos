//! Text comparison independent of repository services and task scheduling.

mod line_cache;
mod review;
mod syntax;
mod transaction;
mod words;
pub use review::{Review, ReviewLine, ReviewLineKind, MAX_REVIEW_BYTES, MAX_REVIEW_LINES};

use editor_core::{Rope, RopeSlice};
pub use gix_imara_diff::Hunk;
use gix_imara_diff::{Algorithm, Diff, IndentHeuristic, IndentLevel, InternedInput};
use line_cache::InternedRopeLines;
pub use transaction::{compare_fragments, compare_ropes};

const MAX_DIFF_LINES: usize = 64 * u16::MAX as usize;
const MAX_DIFF_BYTES: usize = MAX_DIFF_LINES * 128;

// Tree-backed Ropey 2 slices allocate chunk cursors even for a single leaf.
// Keep short contiguous line tokens as borrowed strings to avoid those allocations
// during hashing, equality, and character iteration. Long lines retain rope metrics.
fn line_token(line: editor_core::RopeSlice<'_>) -> editor_core::RopeSlice<'_> {
    line.as_str().map_or(line, editor_core::RopeSlice::from)
}

fn diff_lines(diff: &mut Diff, input: &InternedInput<RopeSlice<'_>>) {
    diff.compute_with(
        Algorithm::Histogram,
        &input.before,
        &input.after,
        input.interner.num_tokens(),
    );
    diff.postprocess_with(
        &input.before,
        &input.after,
        IndentHeuristic::new(|token| IndentLevel::for_ascii_line(input.interner[token].bytes(), 4)),
    );
}

/// Reusable line interning and diff allocations for a base and its edited text.
/// Callers own scheduling, publication, and synchronization.
pub struct LineDiff {
    lines: InternedRopeLines,
    diff: gix_imara_diff::Diff,
}

impl LineDiff {
    pub fn new(base: Rope, document: Rope) -> Self {
        let mut diff = Self {
            lines: InternedRopeLines::new(base, document),
            diff: gix_imara_diff::Diff::default(),
        };
        diff.compute();
        diff
    }

    /// Update either snapshot, retaining base-line interning when only the document changes.
    pub fn update(&mut self, base: Option<Rope>, document: Option<Rope>) {
        if let Some(base) = base {
            self.lines.update_diff_base(base, document);
        } else if let Some(document) = document {
            self.lines.update_doc(document);
        } else {
            return;
        }
        self.compute();
    }

    pub fn base(&self) -> Rope {
        self.lines.diff_base()
    }

    pub fn document(&self) -> Rope {
        self.lines.doc()
    }

    /// Oversized snapshots produce no hunks; updating with smaller text resumes comparison.
    pub fn hunks(&self) -> impl Iterator<Item = Hunk> + '_ {
        self.diff.hunks()
    }

    fn compute(&mut self) {
        let Some(input) = self.lines.interned_lines() else {
            self.diff = gix_imara_diff::Diff::default();
            return;
        };
        diff_lines(&mut self.diff, input);
    }
}

/// Find where an unchanged line of `from` appears in `to`. Lines inside a
/// changed region have no counterpart, and neither do texts too large to compare.
pub fn map_unchanged_line(from: &Rope, to: &Rope, line: usize) -> Option<usize> {
    if line >= from.len_lines(stdx::rope::LINE_TYPE) {
        return None;
    }
    if from == to {
        return Some(line);
    }
    let diff = LineDiff::new(from.clone(), to.clone());
    let target = u32::try_from(line).ok()?;
    let mut hunks = diff.hunks().peekable();
    // Different texts always differ by at least one line; no hunks means oversized.
    hunks.peek()?;
    let mut mapped = line;
    for hunk in hunks {
        if target < hunk.before.start {
            break;
        }
        if target < hunk.before.end {
            return None;
        }
        mapped = line - hunk.before.end as usize + hunk.after.end as usize;
    }
    (mapped < to.len_lines(stdx::rope::LINE_TYPE)).then_some(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_updates_clear_hunks_and_recover() {
        let base = Rope::from("base\n");
        let document = Rope::from("document\n");
        let large = Rope::from("\n".repeat(MAX_DIFF_LINES));
        let mut diff = LineDiff::new(base.clone(), document.clone());
        assert_eq!(diff.hunks().count(), 1);
        diff.update(None, Some(large.clone()));
        assert_eq!(diff.hunks().count(), 0);
        diff.update(None, Some(document.clone()));
        assert_eq!(diff.hunks().count(), 1);
        diff.update(Some(large), None);
        assert_eq!(diff.hunks().count(), 0);
        diff.update(None, Some(base.clone()));
        assert_eq!(diff.hunks().count(), 0);
        diff.update(Some(base.clone()), Some(document.clone()));
        assert_eq!(diff.hunks().count(), 1);

        let large = Rope::from("\n".repeat(MAX_DIFF_LINES));
        let mut diff = LineDiff::new(base.clone(), large.clone());
        assert_eq!(diff.hunks().count(), 0);
        diff.update(None, Some(document.clone()));
        assert_eq!(diff.hunks().count(), 1);
        let mut diff = LineDiff::new(large, document);
        assert_eq!(diff.hunks().count(), 0);
        diff.update(Some(base), None);
        assert_eq!(diff.hunks().count(), 1);
    }

    #[test]
    fn line_tokens_keep_multichunk_lines_and_survive_base_replacement() {
        let long = "α😀".repeat(2000);
        let base = Rope::from_str(&format!("prefix α\n{long}\nend 😀\n"));
        let changed = Rope::from_str(&format!("changed α\n{long}\nend 😀\n"));
        assert!(base.line(1, stdx::rope::LINE_TYPE).as_str().is_none());
        let mut diff = LineDiff::new(base.clone(), changed.clone());
        let hunk = diff.hunks().next().unwrap();
        assert_eq!(hunk.before, 0..1);
        assert_eq!(hunk.after, 0..1);
        diff.update(Some(changed.clone()), None);
        assert_eq!(diff.hunks().count(), 0);
        diff.update(None, Some(base));
        let hunk = diff.hunks().next().unwrap();
        assert_eq!(hunk.before, 0..1);
        assert_eq!(hunk.after, 0..1);
    }

    #[test]
    fn unchanged_lines_map_across_edits_and_changed_lines_do_not() {
        let from = Rope::from("keep\nold\nmiddle\ndropped\nend");
        let to = Rope::from("inserted\nkeep\nnew\nmiddle\nend");
        let mapped: Vec<_> = (0..6)
            .map(|line| map_unchanged_line(&from, &to, line))
            .collect();
        assert_eq!(mapped, [Some(1), None, Some(3), None, Some(4), None]);
        assert_eq!(map_unchanged_line(&from, &from, 2), Some(2));
        assert_eq!(map_unchanged_line(&from, &from, 5), None);
        let empty = Rope::from("");
        assert_eq!(map_unchanged_line(&empty, &to, 0), None);
    }

    #[test]
    fn oversized_texts_map_only_when_identical() {
        let large = Rope::from("\n".repeat(MAX_DIFF_LINES));
        let edited = Rope::from(format!("edit{}", "\n".repeat(MAX_DIFF_LINES)));
        assert_eq!(map_unchanged_line(&large, &edited, 1), None);
        assert_eq!(map_unchanged_line(&large, &large.clone(), 1), Some(1));
    }

    #[test]
    fn line_diffs_reuse_snapshots_across_document_and_base_updates() {
        let mut diff = LineDiff::new(Rope::from("one\ntwo\n"), Rope::from("one\nchanged\n"));
        let hunk = diff.hunks().next().unwrap();
        assert_eq!(hunk.before, 1..2);
        assert_eq!(hunk.after, 1..2);
        diff.update(None, Some(Rope::from("one\ntwo\n")));
        assert_eq!(diff.hunks().count(), 0);
        diff.update(
            Some(Rope::from("different\n")),
            Some(Rope::from("different\n")),
        );
        assert_eq!(diff.hunks().count(), 0);
        diff.update(None, Some(Rope::from("extra\ndifferent\n")));
        let hunk = diff.hunks().next().unwrap();
        assert_eq!(hunk.before, 0..0);
        assert_eq!(hunk.after, 0..1);
    }
}
