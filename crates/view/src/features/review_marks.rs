//! Files checked off as reviewed this session, each valid only while its diff is unchanged.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
};
use vcs::{ComparisonKind, DiffProviderRegistry, FileStatus, ReviewBase};

/// One file's diff in one comparison: either side changing makes a new fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint(u64);

impl Fingerprint {
    /// Hash both sides of the file's diff from `base` to the working tree; blocks on reads.
    pub fn read(
        providers: &DiffProviderRegistry,
        status: &FileStatus,
        base: ReviewBase,
        trust_full: bool,
    ) -> anyhow::Result<Self> {
        let comparison =
            providers.read_comparison(status, ComparisonKind::BaseToWorktree(base), trust_full)?;
        let mut hasher = DefaultHasher::new();
        (comparison.before, comparison.after).hash(&mut hasher);
        Ok(Self(hasher.finish()))
    }
}

/// Marks per comparison base and file path, kept in memory for this session only.
#[derive(Default)]
pub struct ReviewMarks {
    marks: HashMap<ReviewBase, HashMap<PathBuf, Fingerprint>>,
    revision: u64,
}

impl ReviewMarks {
    /// Changes whenever a mark is added or removed, so open lists know to recheck.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn mark(&mut self, base: ReviewBase, path: PathBuf, fingerprint: Fingerprint) {
        self.marks
            .entry(base)
            .or_default()
            .insert(path, fingerprint);
        self.revision += 1;
    }

    pub fn unmark(&mut self, base: ReviewBase, path: &std::path::Path) {
        if let Some(marks) = self.marks.get_mut(&base)
            && marks.remove(path).is_some()
        {
            self.revision += 1;
        }
    }

    /// One comparison's marks, to check against current diffs off the UI thread.
    pub fn for_comparison(
        &self,
        providers: DiffProviderRegistry,
        base: ReviewBase,
        trust_full: bool,
    ) -> ReviewedFiles {
        ReviewedFiles {
            marks: self.marks.get(&base).cloned().unwrap_or_default(),
            providers,
            base,
            trust_full,
        }
    }
}

/// A snapshot of one comparison's marks that can tell which listed files are still reviewed.
pub struct ReviewedFiles {
    marks: HashMap<PathBuf, Fingerprint>,
    providers: DiffProviderRegistry,
    base: ReviewBase,
    trust_full: bool,
}

impl ReviewedFiles {
    /// Whether the file was marked and its diff still matches; reads only marked files.
    pub fn contains(&self, status: &FileStatus) -> bool {
        self.marks.get(status.path()).is_some_and(|marked| {
            Fingerprint::read(&self.providers, status, self.base, self.trust_full)
                .is_ok_and(|current| current == *marked)
        })
    }
}
