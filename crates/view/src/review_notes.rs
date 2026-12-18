//! Notes a reviewer attaches to source lines, handed to an agent as one text.

use std::{
    fmt::Write as _,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use anyhow::{anyhow, ensure, Context as _, Result};
use editor_core::RopeSlice;
use stdx::rope::RopeExt as _;

use crate::{Document, Editor};

/// Each note starts with a heading line, so a file of notes splits on it.
const HEADING: &str = "## ";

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
    /// Absolute path. The text output shows it relative to the repository.
    pub path: PathBuf,
    /// One-based lines, counted in the version that `side` names. `None` notes the whole file.
    pub lines: Option<RangeInclusive<usize>>,
    pub side: NoteSide,
    /// The noted lines' text when the note was written; empty for a whole-file note.
    pub quote: String,
    pub body: String,
}

impl ReviewNote {
    fn key(&self) -> (&Path, Option<(usize, usize)>, &NoteSide) {
        let lines = self
            .lines
            .as_ref()
            .map(|lines| (*lines.start(), *lines.end()));
        (&self.path, lines, &self.side)
    }

    /// Whether both notes cover a common line. Whole-file notes cover none.
    pub fn overlaps(&self, other: &Self) -> bool {
        let shares_line = self
            .lines
            .as_ref()
            .zip(other.lines.as_ref())
            .is_some_and(|(a, b)| a.start() <= b.end() && b.start() <= a.end());
        shares_line && self.path == other.path && self.side == other.side
    }

    /// `path[:lines]`, relative to `root` when inside it, naming the version when it is not the current file.
    pub fn location(&self, root: &Path) -> String {
        let path = self.path.strip_prefix(root).unwrap_or(&self.path);
        let lines = match &self.lines {
            Some(lines) if lines.start() == lines.end() => format!(":{}", lines.start()),
            Some(lines) => format!(":{}-{}", lines.start(), lines.end()),
            None => String::new(),
        };
        let side = match &self.side {
            NoteSide::Current => String::new(),
            NoteSide::Removed(label) => format!(" (removed, as of {label})"),
            NoteSide::Version(label) => format!(" (as of {label})"),
        };
        format!("{}{lines}{side}", path.display())
    }
}

/// An entry that [`parse`] skipped: the one-based line of its heading and why.
#[derive(Debug, PartialEq, Eq)]
pub struct Malformed {
    pub line: usize,
    pub reason: String,
}

/// "line 3: reason; line 9: reason", for reporting skipped entries in one message.
pub fn describe(malformed: &[Malformed]) -> String {
    malformed
        .iter()
        .map(|entry| format!("line {}: {}", entry.line, entry.reason))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Notes in the Markdown that [`Editor::review_notes_text`] writes, with relative paths
/// resolved against `root`. Each line starting with `## ` begins a note; text before the
/// first one is ignored.
pub fn parse(text: &str, root: &Path) -> (Vec<ReviewNote>, Vec<Malformed>) {
    let lines: Vec<&str> = text.lines().collect();
    let starts: Vec<usize> = (0..lines.len())
        .filter(|&line| lines[line].starts_with(HEADING))
        .collect();
    let ends = starts.iter().skip(1).copied().chain([lines.len()]);
    let (mut notes, mut malformed) = (Vec::new(), Vec::new());
    for (start, end) in starts.iter().copied().zip(ends) {
        match parse_note(&lines[start..end], root) {
            Ok(note) => notes.push(note),
            Err(error) => malformed.push(Malformed {
                line: start + 1,
                reason: error.to_string(),
            }),
        }
    }
    (notes, malformed)
}

fn parse_note(entry: &[&str], root: &Path) -> Result<ReviewNote> {
    let (heading, mut rest) = entry
        .split_first()
        .expect("an entry starts with its heading");
    let (path, lines, side) = parse_location(heading[HEADING.len()..].trim(), root)?;
    let mut quote = String::new();
    // Only line notes carry a quote, so a whole-file note's text may open with a code block.
    if lines.is_some()
        && let Some(open) = rest.first().filter(|line| line.starts_with("```"))
    {
        let fence = &open[..open.find(|c| c != '`').unwrap_or(open.len())];
        let close = rest[1..]
            .iter()
            .position(|line| line.trim_end() == fence)
            .context("The quoted lines have no closing fence")?;
        quote = rest[1..=close].join("\n");
        rest = &rest[close + 2..];
    }
    Ok(ReviewNote {
        path,
        lines,
        side,
        quote,
        body: rest.join("\n").trim().to_owned(),
    })
}

type Location = (PathBuf, Option<RangeInclusive<usize>>, NoteSide);

/// The inverse of [`ReviewNote::location`].
fn parse_location(text: &str, root: &Path) -> Result<Location> {
    let label = |marker: &str| {
        let (rest, label) = text.strip_suffix(')')?.rsplit_once(marker)?;
        Some((rest, label.to_owned()))
    };
    let (rest, side) = if let Some((rest, label)) = label(" (removed, as of ") {
        (rest, NoteSide::Removed(label))
    } else if let Some((rest, label)) = label(" (as of ") {
        (rest, NoteSide::Version(label))
    } else {
        (text, NoteSide::Current)
    };
    let (path, lines) = match rest.rsplit_once(':') {
        // Paths may hold colons, so only a trailing number names lines.
        Some((path, lines)) if lines.starts_with(|c: char| c.is_ascii_digit()) => {
            (path, Some(parse_lines(lines)?))
        }
        _ => (rest, None),
    };
    ensure!(!path.is_empty(), "The note has no path");
    Ok((stdx::path::normalize(root.join(path)), lines, side))
}

fn parse_lines(text: &str) -> Result<RangeInclusive<usize>> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    first
        .parse()
        .ok()
        .zip(last.parse().ok())
        .filter(|&(first, last)| (1..=last).contains(&first))
        .map(|(first, last)| first..=last)
        .with_context(|| format!("`{text}` is not a line range"))
}

/// Notes ordered by path then line. One note per path, side and line range.
#[derive(Debug, Default)]
pub struct ReviewNotes {
    notes: Vec<ReviewNote>,
    /// Whether changes save to the workspace repository's notes file.
    autosave: bool,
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

    /// Remove the notes that share a line with `target` in the same version of its file.
    /// Returns how many it removed.
    pub fn remove_overlapping(&mut self, target: &ReviewNote) -> usize {
        let count = self.notes.len();
        self.notes.retain(|note| !note.overlaps(target));
        count - self.notes.len()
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
            .filter_map(|note| note.lines.as_ref())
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

/// The repository root at or above `dir`, found without resolving symlinks so it prefixes
/// document paths, and its Git directory, which a linked worktree's `.git` file names.
fn repository(dir: &Path) -> Option<(&Path, PathBuf)> {
    let root = dir
        .ancestors()
        .find(|ancestor| ancestor.join(".git").exists())?;
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some((root, dot_git));
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    Some((root, root.join(text.strip_prefix("gitdir:")?.trim())))
}

impl Editor {
    pub fn review_notes(&self) -> &ReviewNotes {
        &self.review_notes
    }

    /// Change the notes, then save them if they autosave. The change stays when saving fails.
    pub fn change_review_notes(&mut self, change: impl FnOnce(&mut ReviewNotes)) -> Result<()> {
        change(&mut self.review_notes);
        match self.autosave_file() {
            Some(path) => self.write_review_notes(&path),
            None => Ok(()),
        }
    }

    /// The workspace repository's notes file, in its Git directory so Git never lists it.
    pub fn review_notes_file(&self) -> Option<PathBuf> {
        let (_, git_dir) = repository(self.workspace().root())?;
        Some(git_dir.join("mitos/review-notes.md"))
    }

    /// What note paths are relative to: the repository root, else the workspace root, so the
    /// saved file reads the same from any workspace in the repository.
    pub fn review_notes_root(&self) -> PathBuf {
        let workspace = self.workspace().root();
        repository(workspace)
            .map_or(workspace, |(root, _)| root)
            .to_owned()
    }

    fn autosave_file(&self) -> Option<PathBuf> {
        self.review_notes
            .autosave
            .then(|| self.review_notes_file())
            .flatten()
    }

    /// Whether the notes in memory are already saved in the workspace repository's file.
    pub(crate) fn review_notes_saved(&self) -> bool {
        self.autosave_file().is_some()
    }

    /// Save notes on every change, and load the ones saved in the workspace repository.
    pub fn enable_review_notes_autosave(&mut self) {
        self.review_notes.autosave = true;
        self.load_workspace_review_notes(false);
    }

    /// Load the workspace repository's saved notes, after startup or a directory change.
    /// Notes the previous repository saved are dropped from memory: its own file keeps them.
    pub(crate) fn load_workspace_review_notes(&mut self, previous_saved: bool) {
        if !self.review_notes.autosave {
            return;
        }
        if previous_saved {
            self.review_notes.clear();
        }
        let Some(path) = self.review_notes_file().filter(|path| path.is_file()) else {
            return;
        };
        match self.parse_review_notes_file(&path) {
            Ok((notes, malformed)) => {
                notes
                    .into_iter()
                    .for_each(|note| self.review_notes.set(note));
                if !malformed.is_empty() {
                    let skipped = describe(&malformed);
                    self.set_error(|| {
                        format!("Skipped review notes in {}: {skipped}", path.display())
                    });
                }
            }
            Err(error) => self.set_error(|| format!("{error:#}")),
        }
    }

    fn parse_review_notes_file(&self, path: &Path) -> Result<(Vec<ReviewNote>, Vec<Malformed>)> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Could not read review notes from {}", path.display()))?;
        Ok(parse(&text, &self.review_notes_root()))
    }

    /// Merge the notes in the file at `path` by location: a note there replaces the one in
    /// memory. Returns how many notes the file held and the entries it skipped.
    pub fn read_review_notes(&mut self, path: &Path) -> Result<(usize, Vec<Malformed>)> {
        let (notes, malformed) = self.parse_review_notes_file(path)?;
        let count = notes.len();
        self.change_review_notes(|review_notes| {
            notes.into_iter().for_each(|note| review_notes.set(note));
        })?;
        Ok((count, malformed))
    }

    /// Write all notes to `path` as [`Self::review_notes_text`], creating its directory.
    pub fn write_review_notes(&self, path: &Path) -> Result<()> {
        let write = || {
            if let Some(directory) = path.parent() {
                std::fs::create_dir_all(directory)?;
            }
            std::fs::write(path, self.review_notes_text())
        };
        write().with_context(|| format!("Could not write review notes to {}", path.display()))
    }

    /// A note on the primary selection's lines, or on its whole file, holding the existing
    /// note's body if there is one.
    pub fn review_note(&self, whole_file: bool) -> Result<ReviewNote> {
        let (view, doc) = crate::current_ref!(self);
        let text = doc.text().slice(..);
        let (first, last) = doc.selection(view.id).primary().line_range(text);
        let mut note = match doc.review() {
            Some(review) if !whole_file => review.note(first..=last)?,
            review => {
                let (path, side) = match review {
                    Some(review) => review.note_location(false),
                    None => file_location(doc)
                        .ok_or_else(|| anyhow!("Save this buffer to a path before noting it"))?,
                };
                ReviewNote {
                    path,
                    lines: (!whole_file).then(|| first + 1..=last + 1),
                    side,
                    quote: if whole_file {
                        String::new()
                    } else {
                        quote(text, first, last)
                    },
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

    /// All notes as Markdown: a `## location` heading per note, with paths relative to
    /// [`Self::review_notes_root`], then a line note's quoted lines, then the body. [`parse`] reads it back.
    pub fn review_notes_text(&self) -> String {
        let loader = self.syn_loader.load();
        let root = self.review_notes_root();
        let notes = self.review_notes.notes();
        let mut text = format!("# Review notes ({})\n", notes.len());
        for note in notes {
            write!(text, "\n{HEADING}{}\n", note.location(&root)).unwrap();
            if note.lines.is_some() {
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
                write!(text, "{fence}{language}\n{}\n{fence}\n", note.quote).unwrap();
            }
            writeln!(text, "{}", note.body.trim()).unwrap();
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
            lines: Some(lines),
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

    #[test]
    fn locations_parse_back_into_paths_lines_and_sides() {
        let root = Path::new("/repo");
        let cases = [
            (
                "src/a.rs:3",
                "/repo/src/a.rs",
                Some(3..=3),
                NoteSide::Current,
            ),
            (
                "src/a.rs:3-7",
                "/repo/src/a.rs",
                Some(3..=7),
                NoteSide::Current,
            ),
            ("src/a.rs", "/repo/src/a.rs", None, NoteSide::Current),
            (
                "a.rs:2 (removed, as of HEAD)",
                "/repo/a.rs",
                Some(2..=2),
                NoteSide::Removed("HEAD".into()),
            ),
            (
                "a.rs:2-4 (as of index)",
                "/repo/a.rs",
                Some(2..=4),
                NoteSide::Version("index".into()),
            ),
            (
                "a.rs (as of 1a2b3c)",
                "/repo/a.rs",
                None,
                NoteSide::Version("1a2b3c".into()),
            ),
            (
                "/elsewhere/b:c.rs:9",
                "/elsewhere/b:c.rs",
                Some(9..=9),
                NoteSide::Current,
            ),
            (
                "odd (name).rs",
                "/repo/odd (name).rs",
                None,
                NoteSide::Current,
            ),
        ];
        for (text, path, lines, side) in cases {
            let parsed = parse_location(text, root).unwrap();
            assert_eq!(
                parsed,
                (PathBuf::from(path), lines.clone(), side.clone()),
                "{text}"
            );
            let note = ReviewNote {
                path: path.into(),
                lines,
                side,
                quote: String::new(),
                body: String::new(),
            };
            assert_eq!(note.location(root), text);
        }
        for bad in ["a.rs:0", "a.rs:5-3", "a.rs:1-x", "a.rs:2 (as of )x", ":4"] {
            assert!(parse_location(bad, root).is_err(), "{bad}");
        }
    }

    #[test]
    fn parsing_reads_quotes_and_bodies_and_skips_malformed_entries() {
        let text = "# Review notes (4)\n\
                    \n\
                    ## a.rs:1-2\n\
                    ````rust\n\
                    let s = \"```\";\n\
                    \n\
                    ````\n\
                    First line\n\
                    \n\
                    second paragraph\n\
                    \n\
                    ## a.rs:0\n\
                    ```\n\
                    x\n\
                    ```\n\
                    Bad range\n\
                    \n\
                    ## b.rs\n\
                    ```sh\n\
                    ls\n\
                    ```\n\
                    \n\
                    ## c.rs:4\n\
                    ```\n\
                    never closed\n";
        let (notes, malformed) = parse(text, Path::new("/repo"));
        assert_eq!(
            notes,
            [
                ReviewNote {
                    path: "/repo/a.rs".into(),
                    lines: Some(1..=2),
                    side: NoteSide::Current,
                    quote: "let s = \"```\";\n".into(),
                    body: "First line\n\nsecond paragraph".into(),
                },
                ReviewNote {
                    path: "/repo/b.rs".into(),
                    lines: None,
                    side: NoteSide::Current,
                    quote: String::new(),
                    body: "```sh\nls\n```".into(),
                },
            ]
        );
        assert_eq!(
            malformed,
            [
                Malformed {
                    line: 12,
                    reason: "`0` is not a line range".into()
                },
                Malformed {
                    line: 23,
                    reason: "The quoted lines have no closing fence".into()
                },
            ]
        );
        assert_eq!(
            describe(&malformed),
            "line 12: `0` is not a line range; line 23: The quoted lines have no closing fence"
        );
    }

    #[test]
    fn repositories_are_found_above_a_directory_and_linked_worktrees_name_their_git_directory() {
        let directory = tempfile::tempdir().unwrap();
        let main = directory.path().join("main");
        let linked = directory.path().join("linked");
        std::fs::create_dir_all(main.join(".git/worktrees/linked")).unwrap();
        std::fs::create_dir_all(main.join("src")).unwrap();
        std::fs::create_dir_all(&linked).unwrap();
        let worktree_git_dir = main.join(".git/worktrees/linked");
        std::fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", worktree_git_dir.display()),
        )
        .unwrap();
        assert_eq!(
            repository(&main.join("src")),
            Some((main.as_path(), main.join(".git")))
        );
        assert_eq!(
            repository(&linked),
            Some((linked.as_path(), worktree_git_dir))
        );
    }
}
