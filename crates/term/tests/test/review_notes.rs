use std::{path::Path, time::Duration};

use super::helpers::{isolation, keys, run_event_loop_until_idle, screen, AppBuilder};
use term::application::TestApplication;
use view::{current_ref, features::change_review::ReviewLineKind};

#[cfg(feature = "git")]
fn git(root: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn status(app: &mut TestApplication, needle: &str) -> anyhow::Result<()> {
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        while !app
            .editor
            .get_status()
            .is_some_and(|(message, _)| message.contains(needle))
        {
            run_event_loop_until_idle(app).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    anyhow::ensure!(
        result.is_ok(),
        "Waiting for {needle:?}; status: {:?}",
        app.editor.get_status()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn notes_on_file_lines_are_edited_by_noting_the_same_lines_and_deleted_by_empty_text(
) -> anyhow::Result<()> {
    let Some(root) = isolation::workspace("test::review_notes::notes_on_file_lines_are_edited_by_noting_the_same_lines_and_deleted_by_empty_text")? else {
        return Ok(());
    };
    let workspace = root.join("workspace");
    std::fs::create_dir(workspace.join("src"))?;
    let path = workspace.join("src/lib.rs");
    std::fs::write(&path, "fn one() {}\nfn two() {}\nfn three() {}\n")?;
    let mut app = AppBuilder::new().with_file(&path, None).build()?;

    keys(&mut app, "jxx:vcs-note Check these<ret>").await?;
    keys(&mut app, "ggx:vcs-note First<ret>").await?;
    keys(&mut app, "ggjxx:vcs-note Edited<ret>").await?;
    status(&mut app, "Updated note").await?;
    // The prompt starts with the existing note, so typing adds to it.
    keys(&mut app, "ggx<space>gn again<ret>").await?;
    assert_eq!(
        app.editor.review_notes_text(),
        "# Review notes (2)\n\
         \n\
         ## src/lib.rs:1\n\
         ```rust\n\
         fn one() {}\n\
         ```\n\
         First again\n\
         \n\
         ## src/lib.rs:2-3\n\
         ```rust\n\
         fn two() {}\n\
         fn three() {}\n\
         ```\n\
         Edited\n"
    );
    assert!(screen(&app).contains('✎'));

    keys(&mut app, "ggx<space>gn<C-u><ret>").await?;
    status(&mut app, "Removed note").await?;
    assert_eq!(app.editor.review_notes().notes().len(), 1);
    assert_eq!(app.editor.review_notes().notes()[0].body, "Edited");

    keys(&mut app, ":vcs-note Last<ret>ggjj<space>gN<ret>").await?;
    let (view, doc) = current_ref!(app.editor);
    assert_eq!(
        doc.selection(view.id)
            .primary()
            .line_range(doc.text().slice(..)),
        (0, 0)
    );
    keys(&mut app, "<space>gN<C-x><esc>").await?;
    assert_eq!(app.editor.review_notes().notes().len(), 1);
    assert_eq!(app.editor.review_notes().notes()[0].body, "Edited");
    assert!(app.close().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_by_key_removes_every_note_touching_the_selected_lines() -> anyhow::Result<()> {
    let Some(root) = isolation::workspace(
        "test::review_notes::deleting_by_key_removes_every_note_touching_the_selected_lines",
    )?
    else {
        return Ok(());
    };
    let path = root.join("workspace/notes.txt");
    std::fs::write(&path, "one\ntwo\nthree\nfour\n")?;
    let mut app = AppBuilder::new().with_file(&path, None).build()?;

    keys(&mut app, "ggx:vcs-note First<ret>").await?;
    keys(&mut app, "ggjxx:vcs-note Middle<ret>").await?;
    keys(&mut app, ":vcs-note-file Whole file<ret>").await?;

    // The cursor is on the last line of the two-line note, with nothing selected.
    keys(&mut app, "ggjj<space>gx").await?;
    status(&mut app, "Removed note").await?;
    keys(&mut app, "<space>gx").await?;
    status(&mut app, "no review note").await?;

    keys(&mut app, "ggjxx:vcs-note Middle<ret>").await?;
    keys(&mut app, "%<space>gx").await?;
    status(&mut app, "Removed 2 notes").await?;
    let notes = app.editor.review_notes().notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].body, "Whole file");
    assert!(app.close().await.is_empty());
    Ok(())
}

#[cfg(feature = "git")]
#[tokio::test(flavor = "multi_thread")]
async fn notes_in_a_diff_count_removed_rows_in_the_old_version_and_other_rows_in_the_file(
) -> anyhow::Result<()> {
    let Some(root) = isolation::workspace("test::review_notes::notes_in_a_diff_count_removed_rows_in_the_old_version_and_other_rows_in_the_file")? else {
        return Ok(());
    };
    let workspace = root.join("workspace");
    git(&workspace, &["init"]);
    git(&workspace, &["config", "core.autocrlf", "false"]);
    let path = workspace.join("lib.rs");
    std::fs::write(&path, "fn one() {}\nfn old() {}\nfn three() {}\n")?;
    git(&workspace, &["add", "."]);
    git(&workspace, &["commit", "-m", "initial"]);
    std::fs::write(&path, "fn one() {}\nfn new() {}\nfn three() {}\n")?;
    let mut app = AppBuilder::new().with_file(&path, None).build()?;

    keys(&mut app, ":vcs-diff<ret>").await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while current_ref!(app.editor).1.review().unwrap().is_loading() {
            run_event_loop_until_idle(&mut app).await;
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let row = |app: &TestApplication, needle: &str| {
        current_ref!(app.editor)
            .1
            .text()
            .lines(stdx::rope::LINE_TYPE)
            .position(|line| line.to_string().contains(needle))
            .unwrap()
            + 1
    };
    let removed = row(&app, "fn old");
    let added = row(&app, "fn new");
    assert_eq!(added, removed + 1);

    keys(
        &mut app,
        &format!("{removed}ggx:vcs-note Why remove it?<ret>"),
    )
    .await?;
    keys(
        &mut app,
        &format!("{added}ggx:vcs-note Name it better<ret>"),
    )
    .await?;
    // Across removed and added rows, the note belongs to the current file.
    keys(&mut app, &format!("{removed}ggxx:vcs-note Both<ret>")).await?;
    status(&mut app, "Updated note").await?;
    let header = (0..)
        .find(|&row| {
            current_ref!(app.editor)
                .1
                .review()
                .unwrap()
                .row(row)
                .unwrap()
                .kind
                == ReviewLineKind::Header
        })
        .unwrap()
        + 1;
    keys(&mut app, &format!("{header}ggx:vcs-note Header<ret>")).await?;
    status(&mut app, "no source lines").await?;
    assert_eq!(
        app.editor.review_notes_text(),
        "# Review notes (2)\n\
         \n\
         ## lib.rs:2\n\
         ```rust\n\
         fn new() {}\n\
         ```\n\
         Both\n\
         \n\
         ## lib.rs:2 (removed, as of HEAD)\n\
         ```rust\n\
         fn old() {}\n\
         ```\n\
         Why remove it?\n"
    );
    keys(&mut app, "").await?;
    assert_eq!(screen(&app).matches('✎').count(), 2);
    // Deleting on the added row keeps the note on the removed row of the same line number.
    keys(&mut app, &format!("{added}gg<space>gx")).await?;
    status(&mut app, "Removed note").await?;
    assert_eq!(app.editor.review_notes().notes().len(), 1);
    assert_eq!(app.editor.review_notes().notes()[0].body, "Why remove it?");
    assert!(app.close().await.is_empty());
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn sending_notes_pipes_their_text_to_a_shell_command_and_reports_its_errors(
) -> anyhow::Result<()> {
    let Some(root) = isolation::workspace("test::review_notes::sending_notes_pipes_their_text_to_a_shell_command_and_reports_its_errors")? else {
        return Ok(());
    };
    let workspace = root.join("workspace");
    let path = workspace.join("notes.txt");
    std::fs::write(&path, "first\nsecond\n")?;
    let mut app = AppBuilder::new().with_file(&path, None).build()?;

    keys(&mut app, ":vcs-notes-send cat <gt> empty.md<ret>").await?;
    status(&mut app, "There are no review notes").await?;
    keys(&mut app, "jx:vcs-note Look here<ret>").await?;
    keys(&mut app, ":vcs-notes-send cat <gt> sent.md<ret>").await?;
    status(&mut app, "Sent 1 note").await?;
    assert_eq!(
        std::fs::read_to_string(workspace.join("sent.md"))?,
        app.editor.review_notes_text()
    );
    assert!(app.editor.review_notes_text().contains("## notes.txt:2\n"));
    keys(&mut app, ":vcs-notes-send echo refused <gt>&2; exit 3<ret>").await?;
    status(&mut app, "Shell command failed: refused").await?;
    keys(&mut app, ":vcs-notes-clear<ret>").await?;
    assert!(app.editor.review_notes().is_empty());
    assert!(!workspace.join("empty.md").exists());
    assert!(app.close().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn written_notes_read_back_merged_by_location_and_malformed_entries_are_skipped(
) -> anyhow::Result<()> {
    let Some(root) = isolation::workspace("test::review_notes::written_notes_read_back_merged_by_location_and_malformed_entries_are_skipped")? else {
        return Ok(());
    };
    let workspace = root.join("workspace");
    std::fs::create_dir(workspace.join("src"))?;
    let path = workspace.join("src/lib.rs");
    std::fs::write(&path, "fn one() {}\nfn two() {}\nfn three() {}\n")?;
    let mut app = AppBuilder::new().with_file(&path, None).build()?;

    keys(&mut app, "ggx:vcs-note First<ret>").await?;
    keys(&mut app, "jxx:vcs-note Second<ret>").await?;
    keys(&mut app, ":vcs-note-file About the whole file<ret>").await?;
    let notes = app.editor.review_notes().notes().to_vec();
    assert_eq!(notes.len(), 3);
    assert_eq!(notes[0].lines, None);

    keys(&mut app, ":vcs-notes-write review.md<ret>").await?;
    let file = workspace.join("review.md");
    status(&mut app, &format!("Wrote 3 notes to {}", file.display())).await?;
    let text = std::fs::read_to_string(&file)?;
    assert_eq!(text, app.editor.review_notes_text());
    assert!(text.contains("\n## src/lib.rs\nAbout the whole file\n"));

    keys(
        &mut app,
        ":vcs-notes-clear<ret>:vcs-notes-read review.md<ret>",
    )
    .await?;
    status(&mut app, "Read 3 notes from").await?;
    assert_eq!(app.editor.review_notes().notes(), notes);

    // A body edited in the file replaces the one in memory; notes only in memory stay.
    keys(&mut app, "ggjjx:vcs-note Only in memory<ret>").await?;
    let edited =
        text.replace("First", "Edited by hand") + "\n## src/lib.rs:9-2\n```rust\n```\nBackwards\n";
    std::fs::write(&file, edited)?;
    keys(&mut app, ":vcs-notes-read review.md<ret>").await?;
    status(&mut app, "skipped line 19: `9-2` is not a line range").await?;
    let bodies: Vec<_> = app
        .editor
        .review_notes()
        .notes()
        .iter()
        .map(|note| note.body.as_str())
        .collect();
    assert_eq!(
        bodies,
        [
            "About the whole file",
            "Edited by hand",
            "Second",
            "Only in memory"
        ]
    );
    assert!(app.close().await.is_empty());
    Ok(())
}

#[cfg(feature = "git")]
#[tokio::test(flavor = "multi_thread")]
async fn notes_save_in_the_git_directory_on_every_change_and_load_after_a_restart(
) -> anyhow::Result<()> {
    let Some(root) = isolation::workspace("test::review_notes::notes_save_in_the_git_directory_on_every_change_and_load_after_a_restart")? else {
        return Ok(());
    };
    let workspace = root.join("workspace");
    git(&workspace, &["init"]);
    let path = workspace.join("lib.rs");
    std::fs::write(&path, "fn one() {}\nfn two() {}\n")?;
    let start = |path: &Path| -> anyhow::Result<TestApplication> {
        let mut app = AppBuilder::new().with_file(path, None).build()?;
        app.editor.enable_review_notes_autosave();
        Ok(app)
    };
    let mut app = start(&path)?;
    let file = app.editor.review_notes_file().unwrap();
    assert!(file.starts_with(workspace.join(".git")));

    keys(&mut app, "jx:vcs-note Keep me<ret>").await?;
    status(&mut app, "Added note").await?;
    let notes = app.editor.review_notes().notes().to_vec();
    assert_eq!(
        std::fs::read_to_string(&file)?,
        app.editor.review_notes_text()
    );
    let untracked = std::process::Command::new("git")
        .arg("-C")
        .arg(&workspace)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()?;
    assert_eq!(String::from_utf8(untracked.stdout)?, "?? lib.rs\n");
    assert!(app.close().await.is_empty());

    let mut app = start(&path)?;
    assert_eq!(app.editor.review_notes().notes(), notes);
    keys(&mut app, "").await?;
    assert!(screen(&app).contains('✎'));
    // Clearing leaves an empty list, so the file never holds deleted notes.
    keys(&mut app, ":vcs-notes-clear<ret>").await?;
    status(&mut app, "Deleted 1 note").await?;
    assert_eq!(std::fs::read_to_string(&file)?, "# Review notes (0)\n");
    assert!(app.close().await.is_empty());

    let mut app = start(&path)?;
    assert!(app.editor.review_notes().is_empty());
    assert!(app.close().await.is_empty());
    Ok(())
}
