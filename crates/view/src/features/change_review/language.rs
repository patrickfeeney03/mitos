//! Language requests from diff and old-version buffers. These buffers carry no
//! language-server identity, so requests ask the current file about the same text.

use std::path::Path;

use anyhow::{anyhow, ensure, Result};
use editor_core::{line_ending::line_end_char_index, Rope};
use lsp_client::LanguageServerId;
use stdx::rope::RopeExt as _;

use super::ReviewLineKind;
use crate::{editor::Action, features::request::SelectionRequest, DocumentId, Editor, ViewId};

/// Where a language request at the focused cursor is answered and presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LanguageRequestTarget {
    /// The focused view and document that receive the result.
    pub view: ViewId,
    pub doc: DocumentId,
    /// The document whose servers answer, and the character position to ask about.
    pub source: DocumentId,
    pub pos: usize,
}

impl LanguageRequestTarget {
    pub(crate) fn is_forwarded(&self) -> bool {
        self.doc != self.source
    }

    /// Identify the request so results apply only while both texts and the
    /// focused selection are unchanged.
    pub(crate) fn selection_request(
        &self,
        editor: &Editor,
        cancel: event::TaskHandle,
        servers: Vec<LanguageServerId>,
    ) -> SelectionRequest {
        let doc = editor.document(self.doc).unwrap();
        if self.is_forwarded() {
            let source = editor.document(self.source).unwrap();
            SelectionRequest::forwarded(doc, self.view, cancel, source, servers)
        } else {
            SelectionRequest::new(doc, self.view, cancel, servers)
        }
    }

    /// Explain a forwarded request made before the file's servers are ready.
    pub(crate) fn starting_message(&self, editor: &Editor) -> Option<String> {
        let source = editor.document(self.source)?;
        (self.is_forwarded() && source.has_starting_language_servers()).then(|| {
            format!(
                "The language server for {} is still starting. Try again in a moment",
                source.display_name()
            )
        })
    }
}

/// Resolve the focused cursor. Diff and old-version buffers forward to the same
/// line in the current file; an error explains why a line can't be looked up.
pub(crate) fn language_request_target(editor: &mut Editor) -> Result<LanguageRequestTarget> {
    let (view, doc) = crate::current_ref!(editor);
    let (view, doc_id) = (view.id, doc.id());
    let pos = doc.selection(view).primary().cursor(doc.text().slice(..));
    let (source, pos) = match editor.forwarded_source() {
        Some(source) => source?,
        None => (doc_id, pos),
    };
    Ok(LanguageRequestTarget {
        view,
        doc: doc_id,
        source,
        pos,
    })
}

impl Editor {
    /// The current file and position matching the focused cursor in a diff or
    /// old-version buffer. `None` means the focused buffer answers for itself.
    fn forwarded_source(&mut self) -> Option<Result<(DocumentId, usize)>> {
        let (view, doc) = crate::current_ref!(self);
        let line = doc.cursor_line(view.id);
        let text = doc.text().slice(..);
        let column = doc.selection(view.id).primary().cursor(text) - text.line_to_char_idx(line);
        let (path, snapshot, line) = if let Some(review) = doc.review() {
            let source = match review.source() {
                Some(source) => source,
                None if review.is_loading() => {
                    return Some(Err(anyhow!("Wait for the diff to finish loading")))
                }
                None => return Some(Err(anyhow!("This diff has no source text to look up"))),
            };
            // Projected rows keep their source text character for character.
            // Headers and notices have no source line.
            let (before, line) = match review.row(line) {
                Some(row) if row.kind == ReviewLineKind::Removed => (true, row.before),
                Some(row) => (false, row.after),
                None => (false, None),
            };
            let Some(line) = line else {
                return Some(Err(anyhow!("Move the cursor onto a line of code")));
            };
            (review.path().to_owned(), source.text(before).clone(), line)
        } else {
            // Old-version buffers hold one side's text unchanged.
            let historical = doc.historical()?;
            (historical.path.clone(), doc.text().clone(), line)
        };
        Some(self.locate_in_current_file(&path, &snapshot, line, column))
    }

    fn locate_in_current_file(
        &mut self,
        path: &Path,
        snapshot: &Rope,
        line: usize,
        column: usize,
    ) -> Result<(DocumentId, usize)> {
        let path = stdx::path::canonicalize(path);
        let doc = match self.document_id_by_path(&path) {
            Some(doc) => doc,
            None => {
                ensure!(
                    path.is_file(),
                    "This file no longer exists, so its language server can't look it up"
                );
                self.open(&path, Action::Load)?
            }
        };
        let source = self.document(doc).unwrap();
        ensure!(
            !source.is_binary(),
            "Binary files have no language features"
        );
        let text = source.text();
        let line = text_diff::map_unchanged_line(snapshot, text, line).ok_or_else(|| {
            anyhow!("This line isn't in the current file, so its language server can't look it up")
        })?;
        let start = text.line_to_char_idx(line);
        let end = line_end_char_index(&text.slice(..), line);
        Ok((doc, (start + column).min(end)))
    }
}
