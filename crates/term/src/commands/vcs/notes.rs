//! Review notes: write notes on lines, browse them, and hand them all off as text.

use crate::{
    commands::context::Context,
    keymap::component::PickerItemAction,
    ui::{
        self, overlay::overlaid, picker::PickerCallbackResult, Picker, PickerColumn, PromptEvent,
    },
};
use std::path::PathBuf;
use view::{
    editor::Action,
    quicklist::{QuicklistEntry, QuicklistPosition, QuicklistTarget},
    review_notes::{NoteSide, ReviewNote},
    Editor,
};

/// Notes live in memory either way, so a failed autosave is reported, not undone.
fn save(editor: &mut Editor, note: ReviewNote) {
    let existed = editor.review_notes().matching(&note).is_some();
    let status = match (existed, note.body.trim().is_empty()) {
        (true, true) => "Removed note",
        (true, false) => "Updated note",
        (false, false) => "Added note",
        (false, true) => "Note is empty, nothing added",
    };
    match editor.change_review_notes(|notes| notes.set(note)) {
        Ok(()) => editor.set_status(status),
        Err(error) => editor.set_error(|| format!("{error:#}")),
    }
}

fn prompt(cx: &mut Context, whole_file: bool) {
    let target = match cx.editor.review_note(whole_file) {
        Ok(note) => note,
        Err(error) => {
            cx.editor.set_error(|| error.to_string());
            return;
        }
    };
    let body = target.body.clone();
    let mut target = Some(target);
    let prompt = ui::Prompt::new(
        "note:".into(),
        None,
        ui::completers::none,
        move |cx, input, event| {
            if event == PromptEvent::Validate
                && let Some(mut note) = target.take()
            {
                note.body = input.to_owned();
                save(cx.editor, note);
            }
        },
    )
    .with_line(body, cx.editor);
    cx.push_layer(Box::new(prompt));
}

pub(in crate::commands) fn note(cx: &mut Context) {
    prompt(cx, false);
}

fn note_file(cx: &mut Context) {
    prompt(cx, true);
}

pub(in crate::commands) fn delete(cx: &mut Context) {
    let target = match cx.editor.review_note(false) {
        Ok(note) => note,
        Err(error) => {
            cx.editor.set_error(|| error.to_string());
            return;
        }
    };
    let notes = cx.editor.review_notes().notes();
    if !notes.iter().any(|note| note.overlaps(&target)) {
        cx.editor
            .set_error(|| "There is no review note on these lines");
        return;
    }
    let mut removed = 0;
    let saved = cx
        .editor
        .change_review_notes(|notes| removed = notes.remove_overlapping(&target));
    match saved {
        Ok(()) if removed == 1 => cx.editor.set_status("Removed note"),
        Ok(()) => cx.editor.set_status(format!("Removed {removed} notes")),
        Err(error) => cx.editor.set_error(|| format!("{error:#}")),
    }
}

fn open(editor: &mut Editor, note: &ReviewNote, action: Action) {
    let opened = match &note.lines {
        Some(lines) => {
            let entry = QuicklistEntry {
                target: QuicklistTarget::Path(note.path.clone()),
                position: QuicklistPosition::LineRange {
                    start: lines.start() - 1,
                    end: lines.end() - 1,
                },
            };
            editor.activate_quicklist_entry(editor.tree.focus(), &entry, action)
        }
        None => match editor.open(&note.path, action) {
            Ok(_) => true,
            Err(error) => {
                editor.set_error(|| error.to_string());
                false
            }
        },
    };
    if opened && let NoteSide::Removed(label) | NoteSide::Version(label) = &note.side {
        editor.set_status(format!("This note is on {label}; opened the current file"));
    }
}

fn refreshed(editor: &Editor) -> PickerCallbackResult<ReviewNote, PathBuf> {
    PickerCallbackResult::Refresh {
        options: editor.review_notes().notes().to_vec(),
        editor_data: editor.review_notes_root(),
    }
}

pub(in crate::commands) fn picker(cx: &mut Context) {
    if cx.editor.review_notes().is_empty() {
        cx.editor.set_error(|| "There are no review notes");
        return;
    }
    let columns = [
        PickerColumn::new("location", |note: &ReviewNote, root: &PathBuf| {
            note.location(root).into()
        }),
        PickerColumn::new("note", |note: &ReviewNote, _: &PathBuf| {
            note.body.lines().next().unwrap_or_default().into()
        }),
    ];
    let picker = Picker::new_with_callback_result(
        cx.editor.redraw().clone(),
        columns,
        0,
        cx.editor.review_notes().notes().to_vec(),
        cx.editor.review_notes_root(),
        |cx, note, _, action| {
            open(cx.editor, note, action);
            PickerCallbackResult::Close
        },
    )
    .with_title("Review Notes")
    .with_item_actions(
        |maps| &maps.quicklist_picker,
        |cx, note, action| {
            if action == PickerItemAction::RemoveQuicklistEntry
                && let Some(note) = note
                && let Err(error) = cx.editor.change_review_notes(|notes| notes.remove(note))
            {
                cx.editor.set_error(|| format!("{error:#}"));
            }
            refreshed(cx.editor)
        },
    )
    .with_preview(|_, note| {
        let lines = note.lines.as_ref();
        Some((
            note.path.as_path().into(),
            lines.map(|lines| (lines.start() - 1, lines.end() - 1)),
        ))
    });
    cx.push_layer(Box::new(overlaid(picker)));
}

pub(in crate::commands) mod typed {
    //! Typable review note commands.

    use std::path::Path;

    use crate::{
        commands::context::Context as CommandContext,
        compositor,
        job::{Callback, Job},
    };
    use ::command_line::Args;
    use anyhow::{bail, ensure, Context as _, Result};
    use view::{review_notes, Editor};

    fn plural(count: usize) -> String {
        format!("{count} note{}", if count == 1 { "" } else { "s" })
    }

    /// "1 note" or "N notes"; an error when there are none.
    fn count_label(editor: &Editor) -> Result<String> {
        let count = editor.review_notes().notes().len();
        ensure!(count != 0, "There are no review notes");
        Ok(plural(count))
    }

    fn write_note(
        cx: &mut compositor::Context,
        args: Args,
        whole_file: bool,
        prompt: fn(&mut CommandContext),
    ) -> Result<()> {
        let Some(body) = args.first() else {
            return super::super::typed::run_command(cx, prompt);
        };
        let mut note = cx.editor.review_note(whole_file)?;
        note.body = body.to_owned();
        super::save(cx.editor, note);
        Ok(())
    }

    pub(in crate::commands) fn note(cx: &mut compositor::Context, args: Args) -> Result<()> {
        write_note(cx, args, false, super::note)
    }

    pub(in crate::commands) fn note_file(cx: &mut compositor::Context, args: Args) -> Result<()> {
        write_note(cx, args, true, super::note_file)
    }

    pub(in crate::commands) fn notes(cx: &mut compositor::Context, _args: Args) -> Result<()> {
        super::super::typed::run_command(cx, super::picker)
    }

    pub(in crate::commands) fn yank(cx: &mut compositor::Context, _args: Args) -> Result<()> {
        let count = count_label(cx.editor)?;
        let text = cx.editor.review_notes_text();
        cx.editor.registers.write('+', vec![text])?;
        cx.editor.set_status(format!("Copied {count}"));
        Ok(())
    }

    pub(in crate::commands) fn send(cx: &mut compositor::Context, args: Args) -> Result<()> {
        let count = count_label(cx.editor)?;
        let text = cx.editor.review_notes_text().into();
        let shell = cx.editor.config().shell.clone();
        let command = args.join(" ");
        let directory = stdx::env::current_working_dir();
        let send = async move {
            view::features::shell::send(&shell, &command, text, &directory).await?;
            Ok(Callback::editor(move |editor: &mut Editor| {
                editor.set_status(format!("Sent {count}"));
            }))
        };
        let activity = cx.editor.start_cancellable_activity("Shell", None);
        cx.jobs
            .add(Job::with_callback(send).with_activity(activity));
        Ok(())
    }

    pub(in crate::commands) fn write(cx: &mut compositor::Context, args: Args) -> Result<()> {
        let count = count_label(cx.editor)?;
        let path = stdx::path::canonicalize(Path::new(&args[0]));
        cx.editor.write_review_notes(&path)?;
        cx.editor
            .set_status(format!("Wrote {count} to {}", path.display()));
        Ok(())
    }

    pub(in crate::commands) fn read(cx: &mut compositor::Context, args: Args) -> Result<()> {
        let path = match args.first() {
            Some(path) => stdx::path::canonicalize(Path::new(path)),
            None => cx
                .editor
                .review_notes_file()
                .context("Not in a Git repository; give the notes file's path")?,
        };
        let (count, malformed) = cx.editor.read_review_notes(&path)?;
        let read = format!("Read {} from {}", plural(count), path.display());
        if !malformed.is_empty() {
            bail!("{read}; skipped {}", review_notes::describe(&malformed));
        }
        cx.editor.set_status(read);
        Ok(())
    }

    pub(in crate::commands) fn clear(cx: &mut compositor::Context, _args: Args) -> Result<()> {
        let count = count_label(cx.editor)?;
        cx.editor.change_review_notes(|notes| notes.clear())?;
        cx.editor.set_status(format!("Deleted {count}"));
        Ok(())
    }
}
