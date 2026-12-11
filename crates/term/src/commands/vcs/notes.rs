//! Review notes: write notes on lines, browse them, and hand them all off as text.

use crate::{
    commands::context::Context,
    keymap::component::PickerItemAction,
    ui::{
        self, overlay::overlaid, picker::PickerCallbackResult, Picker, PickerColumn, PromptEvent,
    },
};
use view::{
    editor::Action,
    quicklist::{QuicklistEntry, QuicklistPosition, QuicklistTarget},
    review_notes::{NoteSide, ReviewNote},
    Editor,
};

fn save(editor: &mut Editor, note: ReviewNote) {
    let existed = editor.review_notes.matching(&note).is_some();
    let status = match (existed, note.body.trim().is_empty()) {
        (true, true) => "Removed note",
        (true, false) => "Updated note",
        (false, false) => "Added note",
        (false, true) => "Note is empty, nothing added",
    };
    editor.review_notes.set(note);
    editor.set_status(status);
}

pub(in crate::commands) fn note(cx: &mut Context) {
    let target = match cx.editor.review_note_at_selection() {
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

fn open(editor: &mut Editor, note: &ReviewNote, action: Action) {
    let entry = QuicklistEntry {
        target: QuicklistTarget::Path(note.path.clone()),
        position: QuicklistPosition::LineRange {
            start: note.lines.start() - 1,
            end: note.lines.end() - 1,
        },
    };
    if editor.activate_quicklist_entry(editor.tree.focus(), &entry, action)
        && let NoteSide::Removed(label) | NoteSide::Version(label) = &note.side
    {
        editor.set_status(format!("This note is on {label}; opened the current file"));
    }
}

fn refreshed(editor: &Editor) -> PickerCallbackResult<ReviewNote, ()> {
    PickerCallbackResult::Refresh {
        options: editor.review_notes.notes().to_vec(),
        editor_data: (),
    }
}

pub(in crate::commands) fn picker(cx: &mut Context) {
    if cx.editor.review_notes.is_empty() {
        cx.editor.set_error(|| "There are no review notes");
        return;
    }
    let columns = [
        PickerColumn::new("location", |note: &ReviewNote, _: &()| {
            note.location().into()
        }),
        PickerColumn::new("note", |note: &ReviewNote, _: &()| {
            note.body.lines().next().unwrap_or_default().into()
        }),
    ];
    let picker = Picker::new_with_callback_result(
        cx.editor.redraw().clone(),
        columns,
        0,
        cx.editor.review_notes.notes().to_vec(),
        (),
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
            {
                cx.editor.review_notes.remove(note);
            }
            refreshed(cx.editor)
        },
    )
    .with_preview(|_, note| {
        Some((
            note.path.as_path().into(),
            Some((note.lines.start() - 1, note.lines.end() - 1)),
        ))
    });
    cx.push_layer(Box::new(overlaid(picker)));
}

pub(in crate::commands) mod typed {
    //! Typable review note commands.

    use crate::{
        compositor,
        job::{Callback, Job},
    };
    use ::command_line::Args;
    use anyhow::{ensure, Result};
    use view::Editor;

    /// "1 note" or "N notes"; an error when there are none.
    fn count_label(editor: &Editor) -> Result<String> {
        let count = editor.review_notes.notes().len();
        ensure!(count != 0, "There are no review notes");
        Ok(format!("{count} note{}", if count == 1 { "" } else { "s" }))
    }

    pub(in crate::commands) fn note(cx: &mut compositor::Context, args: Args) -> Result<()> {
        let Some(body) = args.first() else {
            return super::super::typed::run_command(cx, super::note);
        };
        let mut note = cx.editor.review_note_at_selection()?;
        note.body = body.to_owned();
        super::save(cx.editor, note);
        Ok(())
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

    pub(in crate::commands) fn clear(cx: &mut compositor::Context, _args: Args) -> Result<()> {
        let count = count_label(cx.editor)?;
        cx.editor.review_notes.clear();
        cx.editor.set_status(format!("Deleted {count}"));
        Ok(())
    }
}
