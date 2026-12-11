//! Notes a reviewer attaches to source lines, handed to an agent as one text.

use std::{
    fmt::Write as _,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use anyhow::{anyhow, Result};
use editor_core::RopeSlice;
use stdx::rope::RopeExt as _;

use crate::{Document, Editor};

/// The version of the file that a note's line numbers count in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoteSide {
    /// The working tree file or its open buffer.
    Current,
    /// Lines a diff removed, counted in the older version it shows.
    Removed(String),
    /// Lines of a fixed version that is not the current file, such as a commit or the index.
    Version(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewNote {
    /// Absolute path. The text output shows it relative to its repository.
    pub path: PathBuf,
    /// One-based lines, counted in the version that `side` names.
    pub lines: RangeInclusive<usize>,
    pub side: NoteSide,
    /// The noted lines' text when the note was written.
    pub quote: String,
    pub body: String,
}

impl ReviewNote {
    fn key(&self) -> (&Path, usize, usize, &NoteSide) {
        (
            &self.path,
            *self.lines.start(),
            *self.lines.end(),
            &self.side,
        )
    }

    /// Repository-relative `path:lines`, naming the version when it is not the current file.
    pub fn location(&self) -> String {
        let root = workspace::ResolvedWorkspace::resolve(self.path.parent().unwrap_or(&self.path))
            .into_root();
        let path = self.path.strip_prefix(&root).unwrap_or(&self.path);
        let (first, last) = (self.lines.start(), self.lines.end());
        let lines = if first == last {
            first.to_string()
        } else {
            format!("{first}-{last}")
        };
        let side = match &self.side {
            NoteSide::Current => String::new(),
            NoteSide::Removed(label) => format!(" (removed, as of {label})"),
            NoteSide::Version(label) => format!(" (as of {label})"),
        };
        format!("{}:{lines}{side}", path.display())
    }
}

/// Session notes, ordered by path then line. One note per path, side and line range.
#[derive(Debug, Default)]
pub struct ReviewNotes {
    notes: Vec<ReviewNote>,
}

impl ReviewNotes {
    pub fn notes(&self) -> &[ReviewNote] {
        &self.notes
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    fn position(&self, note: &ReviewNote) -> Result<usize, usize> {
        self.notes
            .binary_search_by(|probe| probe.key().cmp(&note.key()))
    }

    /// The note on the same path, side and lines as `note`.
    pub fn matching(&self, note: &ReviewNote) -> Option<&ReviewNote> {
        self.position(note).ok().map(|index| &self.notes[index])
    }

    /// Add `note`, replacing the note on the same lines. An empty body removes that note.
    pub fn set(&mut self, note: ReviewNote) {
        match (self.position(&note), note.body.trim().is_empty()) {
            (Ok(index), true) => {
                self.notes.remove(index);
            }
            (Ok(index), false) => self.notes[index] = note,
            (Err(_), true) => {}
            (Err(index), false) => self.notes.insert(index, note),
        }
    }

    pub fn remove(&mut self, note: &ReviewNote) {
        if let Ok(index) = self.position(note) {
            self.notes.remove(index);
        }
    }

    pub fn clear(&mut self) {
        self.notes.clear();
    }

    /// One-based line ranges noted in `path` on `side`.
    pub(crate) fn ranges<'a>(
        &'a self,
        path: &'a Path,
        side: &'a NoteSide,
    ) -> impl Iterator<Item = &'a RangeInclusive<usize>> + 'a {
        self.notes
            .iter()
            .filter(move |note| note.path == path && &note.side == side)
            .map(|note| &note.lines)
    }
}

/// Text of the zero-based lines `first..=last`, without the final line ending.
pub(crate) fn quote(text: RopeSlice, first: usize, last: usize) -> String {
    let end = (last + 1).min(text.len_lines(stdx::rope::LINE_TYPE));
    let lines = text
        .slice(text.line_to_char_idx(first)..text.line_to_char_idx(end))
        .to_string();
    lines.lines().collect::<Vec<_>>().join("\n")
}

/// The file and version an ordinary or historical buffer's lines belong to.
fn file_location(doc: &Document) -> Option<(PathBuf, NoteSide)> {
    match doc.historical() {
        Some(source) => Some((source.path.clone(), NoteSide::Version(source.label.clone()))),
        None => Some((doc.path()?.to_owned(), NoteSide::Current)),
    }
}

impl Editor {
    /// A note on the primary selection's lines, holding the existing note's body if there is one.
    pub fn review_note_at_selection(&self) -> Result<ReviewNote> {
        let (view, doc) = crate::current_ref!(self);
        let text = doc.text().slice(..);
        let (first, last) = doc.selection(view.id).primary().line_range(text);
        let mut note = match doc.review() {
            Some(review) => review.note(first..=last)?,
            None => {
                let (path, side) = file_location(doc)
                    .ok_or_else(|| anyhow!("Save this buffer to a path before noting it"))?;
                ReviewNote {
                    path,
                    lines: first + 1..=last + 1,
                    side,
                    quote: quote(text, first, last),
                    body: String::new(),
                }
            }
        };
        if let Some(existing) = self.review_notes.matching(&note) {
            note.body.clone_from(&existing.body);
        }
        Ok(note)
    }

    /// Zero-based lines of `doc` that carry a note, in order.
    pub fn noted_lines(&self, doc: &Document) -> Vec<usize> {
        if self.review_notes.is_empty() {
            return Vec::new();
        }
        if let Some(review) = doc.review() {
            return review.noted_rows(&self.review_notes);
        }
        let Some((path, side)) = file_location(doc) else {
            return Vec::new();
        };
        let mut lines: Vec<_> = self
            .review_notes
            .ranges(&path, &side)
            .flat_map(|lines| lines.start() - 1..=lines.end() - 1)
            .collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }

    /// All notes as Markdown, each with its location, the quoted lines and its body.
    pub fn review_notes_text(&self) -> String {
        let loader = self.syn_loader.load();
        let notes = self.review_notes.notes();
        let mut text = format!("Review notes ({})\n", notes.len());
        for note in notes {
            let language = loader
                .language_for_filename(&note.path)
                .map_or("", |language| {
                    loader.language(language).config().language_id.as_str()
                });
            // A fence longer than any backtick run in the quote keeps the quote intact.
            let longest = note
                .quote
                .split(|c| c != '`')
                .map(str::len)
                .max()
                .unwrap_or(0);
            let fence = "`".repeat(longest.max(2) + 1);
            write!(
                text,
                "\n{}\n{fence}{language}\n{}\n{fence}\n{}\n",
                note.location(),
                note.quote,
                note.body.trim_end(),
            )
            .unwrap();
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(path: &str, lines: RangeInclusive<usize>, body: &str) -> ReviewNote {
        ReviewNote {
            path: path.into(),
            lines,
            side: NoteSide::Current,
            quote: String::new(),
            body: body.into(),
        }
    }

    #[test]
    fn notes_stay_ordered_and_one_per_range() {
        let mut notes = ReviewNotes::default();
        notes.set(note("/b.rs", 1..=1, "b"));
        notes.set(note("/a.rs", 9..=9, "late"));
        notes.set(note("/a.rs", 2..=3, "early"));
        notes.set(note("/a.rs", 2..=3, "edited"));
        let bodies: Vec<_> = notes
            .notes()
            .iter()
            .map(|note| note.body.as_str())
            .collect();
        assert_eq!(bodies, ["edited", "late", "b"]);
        notes.set(note("/a.rs", 9..=9, " "));
        notes.set(note("/c.rs", 1..=1, ""));
        let bodies: Vec<_> = notes
            .notes()
            .iter()
            .map(|note| note.body.as_str())
            .collect();
        assert_eq!(bodies, ["edited", "b"]);
    }
}
