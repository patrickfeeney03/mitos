//! Hover and navigation in diff and old-version buffers ask the current file's
//! language servers about the same line.
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use editor_core::Selection;
use serde_json::{json, Value};
use stdx::rope::RopeExt as _;
use term::application::TestApplication;
use view::{current, current_ref, editor::Action, features::change_review::ReviewLineKind};

use super::helpers::{
    isolation, keys,
    lsp::{self, Gate, ServerConfig},
    run_event_loop_until_idle, test_config, AppBuilder,
};

const LANGUAGE: &str = "diff-language";
const NOT_IN_FILE: &str =
    "This line isn't in the current file, so its language server can't look it up";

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

/// One repository file with a hover server and a navigation server. Servers
/// stay in initialization until [`Fixture::initialize`].
struct Fixture {
    app: TestApplication,
    path: PathBuf,
    gate: Gate,
    hover_log: PathBuf,
    navigation_log: PathBuf,
}

impl Fixture {
    /// `commits` are committed in order; `on_disk` is left in the working tree.
    fn new(dir: &Path, commits: &[&str], on_disk: &str) -> anyhow::Result<Self> {
        git(dir, &["init"]);
        git(dir, &["config", "core.autocrlf", "false"]);
        let path = dir.join(format!("document.{LANGUAGE}"));
        for (index, text) in commits.iter().enumerate() {
            std::fs::write(&path, text)?;
            git(dir, &["add", "."]);
            git(dir, &["commit", "-m", &format!("commit {index}")]);
        }
        std::fs::write(&path, on_disk)?;
        let gate = Gate::new(dir.join("initialize-ready"));
        gate.close()?;
        let servers = ServerConfig::feature("alpha", "--language-features", dir)
            .initialize_gate(&gate)
            .toml()
            + &ServerConfig::feature("beta", "--navigation", dir)
                .initialize_gate(&gate)
                .toml();
        let mut config = test_config();
        config.editor.lsp.enable = true;
        let mut app = AppBuilder::new()
            .with_config(config)
            .with_lang_loader(lsp::syntax_loader(
                LANGUAGE,
                LANGUAGE,
                &["alpha", "beta"],
                &servers,
            ))
            .build()?;
        app.editor.open(&path, Action::Replace)?;
        let path = current_ref!(app.editor).1.path().unwrap().to_owned();
        Ok(Self {
            app,
            path,
            gate,
            hover_log: lsp::log_path(dir, "alpha"),
            navigation_log: lsp::log_path(dir, "beta"),
        })
    }

    async fn initialize(&mut self) -> anyhow::Result<()> {
        self.gate.release()?;
        lsp::initialize(&mut self.app, 2).await
    }

    fn in_source(&self) -> bool {
        current_ref!(self.app.editor).1.path() == Some(&self.path)
    }

    fn in_review(&self) -> bool {
        current_ref!(self.app.editor).1.review().is_some()
    }

    /// Wait for the focused diff buffer to finish loading.
    async fn ready(&mut self) -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(10), async {
            while current_ref!(self.app.editor)
                .1
                .review()
                .is_none_or(|review| review.is_loading())
            {
                run_event_loop_until_idle(&mut self.app).await;
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok(())
    }

    /// Put the cursor `column` characters into the first diff row of `kind`
    /// showing `text`. An empty `text` matches any row of that kind.
    fn select_row(&mut self, kind: ReviewLineKind, text: &str, column: usize) {
        let (view, doc) = current!(self.app.editor);
        let row = doc
            .review()
            .unwrap()
            .review()
            .lines
            .iter()
            .position(|line| line.kind == kind && (text.is_empty() || line.text == text))
            .unwrap_or_else(|| panic!("no {kind:?} row showing {text:?}"));
        let pos = doc.text().line_to_char_idx(row) + column;
        doc.set_selection(view.id, Selection::point(pos));
    }

    fn status(&self) -> String {
        self.app
            .editor
            .get_status()
            .map(|(status, _)| status.to_string())
            .unwrap_or_default()
    }

    fn screen(&self) -> String {
        let buffer = self.app.terminal_backend().buffer();
        buffer
            .content
            .chunks(buffer.area.width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn wait_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) -> anyhow::Result<()> {
        let waited = tokio::time::timeout(Duration::from_secs(10), async {
            while !done(self) {
                keys(&mut self.app, "").await?;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            anyhow::Ok(())
        })
        .await;
        match waited {
            Ok(result) => result,
            Err(_) => anyhow::bail!(
                "timed out waiting for {what}; status: {:?}\n{}",
                self.status(),
                self.screen()
            ),
        }
    }

    /// The file and position of each `method` request the server received.
    fn requests(log: &Path, method: &str) -> anyhow::Result<Vec<(String, Value)>> {
        let records = match lsp::read_log(log) {
            Ok(records) => records,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        Ok(records
            .into_iter()
            .filter(|message| message["method"] == method)
            .map(|message| {
                let uri = message["params"]["textDocument"]["uri"]
                    .as_str()
                    .unwrap_or_default();
                let name = uri.rsplit('/').next().unwrap_or_default().to_owned();
                (name, message["params"]["position"].clone())
            })
            .collect())
    }

    fn file_name(&self) -> String {
        format!("document.{LANGUAGE}")
    }

    fn position(line: usize, character: usize) -> Value {
        json!({"line": line, "character": character})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn diff_rows_forward_hover_and_navigation_through_unsaved_edits() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut f = Fixture::new(
        dir.path(),
        &["keep line\nold line\nend\n"],
        "keep line\nnew line\nend\n",
    )?;
    f.initialize().await?;
    // The unstaged diff shows the file on disk; the buffer gains a line above it.
    keys(&mut f.app, "ggOunsaved<esc>:vcs-diff unstaged<ret>").await?;
    f.ready().await?;

    f.select_row(ReviewLineKind::Added, "new line", 4);
    keys(&mut f.app, "<space>k").await?;
    f.wait_until("the hover popup", |f| f.screen().contains("alpha: unsaved"))
        .await?;
    assert!(f.in_review(), "hover keeps the diff focused");
    assert_eq!(
        Fixture::requests(&f.hover_log, "textDocument/hover")?,
        [(f.file_name(), Fixture::position(2, 4))],
        "disk line 1 is buffer line 2 after the unsaved insertion"
    );

    keys(&mut f.app, "<esc>").await?;
    f.select_row(ReviewLineKind::Context, "keep line", 2);
    keys(&mut f.app, "gd").await?;
    f.wait_until("the definition jump", Fixture::in_source)
        .await?;
    assert_eq!(
        Fixture::requests(&f.navigation_log, "textDocument/definition")?,
        [(f.file_name(), Fixture::position(1, 2))]
    );
    keys(&mut f.app, "<C-o>").await?;
    assert!(f.in_review(), "the jumplist returns to the diff");

    // A removed line has no counterpart that a server could look up.
    f.select_row(ReviewLineKind::Removed, "old line", 0);
    keys(&mut f.app, "gd").await?;
    assert_eq!(f.status(), NOT_IN_FILE);
    f.select_row(ReviewLineKind::Header, "", 0);
    keys(&mut f.app, "<space>k").await?;
    assert_eq!(f.status(), "Move the cursor onto a line of code");
    // Highlights would select text in the file instead of the diff.
    f.select_row(ReviewLineKind::Added, "new line", 0);
    view::features::navigation::request(
        &mut f.app.editor,
        view::features::navigation::NavigationKind::SelectReferences,
    );
    assert_eq!(
        f.status(),
        "Selecting references isn't available in diffs or old versions"
    );
    assert!(f.in_review());
    assert_eq!(
        Fixture::requests(&f.navigation_log, "textDocument/definition")?.len(),
        1,
        "rejected rows send no requests"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn diff_rows_report_starting_servers_and_load_closed_files() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut f = Fixture::new(dir.path(), &["keep line\n"], "keep line\nadded line\n")?;
    keys(&mut f.app, ":vcs-diff unstaged<ret>").await?;
    f.ready().await?;
    f.select_row(ReviewLineKind::Added, "added line", 3);
    keys(&mut f.app, "<space>k").await?;
    assert!(
        f.status()
            .contains("is still starting. Try again in a moment"),
        "{}",
        f.status()
    );

    f.initialize().await?;
    keys(&mut f.app, "<space>k").await?;
    f.wait_until("the hover popup", |f| {
        f.screen().contains("alpha: keep line")
    })
    .await?;
    keys(&mut f.app, "<esc>").await?;

    // Closing the file leaves the diff; the next request loads it in the background.
    let source = f.app.editor.document_by_path(&f.path).unwrap().id();
    assert!(f.app.editor.close_document(source, false).is_ok());
    run_event_loop_until_idle(&mut f.app).await;
    f.ready().await?;
    assert!(f.app.editor.document_by_path(&f.path).is_none());
    keys(&mut f.app, "gd").await?;
    f.wait_until("the definition jump", Fixture::in_source)
        .await?;
    assert_eq!(
        Fixture::requests(&f.navigation_log, "textDocument/definition")?,
        [(f.file_name(), Fixture::position(1, 3))]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn history_diffs_and_old_versions_forward_lines_that_still_exist() -> anyhow::Result<()> {
    let Some(root) = isolation::workspace(
        "test::diff_language::history_diffs_and_old_versions_forward_lines_that_still_exist",
    )?
    else {
        return Ok(());
    };
    let workspace = root.join("workspace");
    let mut f = Fixture::new(
        &workspace,
        &[
            "fn old_version() {}\nshared line\n",
            "fn new_version() {}\nshared line\n",
        ],
        "inserted\nfn new_version() {}\nshared line\n",
    )?;
    f.initialize().await?;
    keys(&mut f.app, ":vcs-file-history<ret>commit 1").await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !f.in_review() {
            keys(&mut f.app, "<A-o>").await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    f.ready().await?;

    // The commit's version maps past the uncommitted line above it.
    f.select_row(ReviewLineKind::Added, "fn new_version() {}", 3);
    keys(&mut f.app, "<space>k").await?;
    f.wait_until("the hover popup", |f| {
        f.screen().contains("alpha: inserted")
    })
    .await?;
    assert_eq!(
        Fixture::requests(&f.hover_log, "textDocument/hover")?,
        [(f.file_name(), Fixture::position(1, 3))]
    );
    keys(&mut f.app, "<esc>").await?;

    // Enter opens the old version itself, which forwards the same way.
    f.select_row(ReviewLineKind::Removed, "fn old_version() {}", 0);
    keys(&mut f.app, "<ret>").await?;
    f.wait_until("the old version", |f| {
        let doc = current_ref!(f.app.editor).1;
        doc.path().is_none()
            && doc.review().is_none()
            && doc.text().to_string().starts_with("fn old_version")
    })
    .await?;
    keys(&mut f.app, "<space>k").await?;
    assert_eq!(f.status(), NOT_IN_FILE);
    keys(&mut f.app, "jgd").await?;
    f.wait_until("the definition jump", Fixture::in_source)
        .await?;
    assert_eq!(
        Fixture::requests(&f.navigation_log, "textDocument/definition")?,
        [(f.file_name(), Fixture::position(2, 0))],
        "the unchanged line below is still in the file"
    );
    Ok(())
}
