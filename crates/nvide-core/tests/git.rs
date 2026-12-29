//! Runs a core and its Git host as real processes.

mod common;

use common::*;
use nvide_ipc::schema::{self, KeyCode};
use std::{error::Error, path::Path, process::Command};

fn git(directory: &Path, arguments: &[&str]) -> Result<(), Box<dyn Error>> {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
        .args(arguments)
        .current_dir(directory)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into())
    }
}

#[cfg(unix)]
fn kill_host(core: &std::process::Child) -> Result<(), Box<dyn Error>> {
    let core = core.id().to_string();
    let killed = Command::new("pkill")
        .args(["-9", "-P", &core, "nvide-git"])
        .status()?;
    assert!(killed.success());
    Ok(())
}

#[test]
fn the_changed_files_are_listed_and_follow_a_save() -> Result<(), Box<dyn Error>> {
    // `cargo test --workspace` builds the host. A single-package run does not.
    let name = format!("nvide-git{}", std::env::consts::EXE_SUFFIX);
    let host = Path::new(env!("CARGO_BIN_EXE_nvide-core")).with_file_name(name);
    assert!(host.is_file(), "run `cargo build -p nvide-git` first");
    let root = std::env::temp_dir().join(format!("nvide-changes-{}", std::process::id()));
    let project = root.join("project");
    std::fs::create_dir_all(&project)?;

    let endpoint = test_endpoint("git")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let mut child = core_command(&endpoint, &root.join("state")).spawn()?;
    let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
    client.open(&schema::OpenRequest {
        trace_id: 1,
        size: SIZE,
        path: project.display().to_string(),
    })?;
    press(&mut client, KeyCode::Escape, "", false)?;
    let list = |view: &schema::EditorView| view.panes.last().cloned().unwrap_or_default();

    // Without a repository the list says so, and `r` looks again.
    press(&mut client, KeyCode::Text, ":git", false)?;
    press(&mut client, KeyCode::Enter, "", false)?;
    let view = view_until(&mut client, |view| list(view).header == " Git ")?;
    assert!(!list(&view).lines[0].is_empty());
    git(&project, &["init", "-q", "-b", "main"])?;
    for (name, value) in [
        ("user.name", "t"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&project, &["config", name, value])?;
    }
    std::fs::write(project.join("a"), "1\n")?;
    std::fs::write(project.join("b"), "1\n")?;
    git(&project, &["add", "."])?;
    git(&project, &["commit", "-qm", "one"])?;
    std::fs::write(project.join("b"), "22\n")?;
    press(&mut client, KeyCode::Text, "r", false)?;
    let view = view_until(&mut client, |view| {
        list(view).header == " changes on main (1) "
    })?;
    assert_eq!(list(&view).lines, [" M b"]);
    assert_eq!(list(&view).selections.len(), 1);

    let view = press(&mut client, KeyCode::Enter, "", false)?;
    assert_eq!(list(&view).header, " b, not staged (reading) ");
    let view = view_until(&mut client, |view| {
        list(view).header == " b, not staged (1 hunk) "
    })?;
    assert_eq!(list(&view).lines, ["line 1", "-1", "+22"]);
    assert_eq!(list(&view).colors.len(), 2);
    // Nothing is written before the project is trusted.
    press(&mut client, KeyCode::Text, "jjs", false)?;
    view_until(&mut client, |view| view.message.contains(":trust"))?;
    // No hook runs either.
    let hook = |name: &str, script: &str| -> std::io::Result<()> {
        let path = project.join(".git/hooks").join(name);
        std::fs::create_dir_all(project.join(".git/hooks"))?;
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho {name} >> ../hooks\n{script}\n"),
        )?;
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        Ok(())
    };
    hook("pre-commit", "")?;
    for write in [":commit -untrusted", ":push", ":pull"] {
        press(&mut client, KeyCode::Text, write, false)?;
        let view = press(&mut client, KeyCode::Enter, "", false)?;
        assert_eq!(view.message, "git is working", "{write}");
        let view = view_until(&mut client, |view| view.message != "git is working")?;
        assert!(view.message.contains(":trust"), "{write}: {}", view.message);
    }
    assert!(!root.join("hooks").exists());
    press(&mut client, KeyCode::Text, ":trust", false)?;
    press(&mut client, KeyCode::Enter, "", false)?;
    press(&mut client, KeyCode::Text, "w", true)?;
    press(&mut client, KeyCode::Text, "j", false)?;
    // Only the added line, and then the rest.
    let view = press(&mut client, KeyCode::Text, "s", false)?;
    assert_eq!(view.message, "");
    let view = view_until(&mut client, |view| {
        list(view).lines.len() == 3 && view.refresh_ms == 0
    })?;
    assert_eq!(list(&view).lines, ["line 1", "-1", " 22"]);
    press(&mut client, KeyCode::Text, "ks", false)?;
    view_until(&mut client, |view| {
        list(view).header == " b, not staged (no changes) "
    })?;
    press(&mut client, KeyCode::Tab, "", false)?;
    view_until(&mut client, |view| {
        list(view).header == " b, staged (1 hunk) "
    })?;
    let view = press(&mut client, KeyCode::Escape, "", false)?;
    assert_eq!(list(&view).lines, ["M  b"]);
    let view = press(&mut client, KeyCode::Text, "s", false)?;
    assert_eq!(view.message, "all of this file is staged");
    press(&mut client, KeyCode::Text, "u", false)?;
    view_until(&mut client, |view| list(view).lines == [" M b"])?;
    // Nothing is staged, and Git explains that in several lines.
    press(&mut client, KeyCode::Text, ":commit x", false)?;
    let view = press(&mut client, KeyCode::Enter, "", false)?;
    assert_eq!(view.message, "git is working");
    let view = view_until(&mut client, |view| list(view).header == " Git ")?;
    assert!(list(&view).lines.concat().contains("b"));
    assert_eq!(view.message, "");
    press(&mut client, KeyCode::Text, "w", true)?;
    press(&mut client, KeyCode::Text, "js", false)?;
    view_until(&mut client, |view| list(view).lines == ["M  b"])?;
    press(&mut client, KeyCode::Text, ":commit second", false)?;
    press(&mut client, KeyCode::Enter, "", false)?;
    let view = view_until(&mut client, |view| {
        list(view).header == " changes on main (0) "
    })?;
    assert!(view.message.ends_with("] second"), "{}", view.message);
    std::fs::write(project.join("b"), "333\n")?;
    press(&mut client, KeyCode::Text, "w", true)?;
    press(&mut client, KeyCode::Text, "jr", false)?;
    view_until(&mut client, |view| list(view).lines == [" M b"])?;
    let view = press(&mut client, KeyCode::Text, "o", false)?;
    assert_eq!(view.title, "b");
    std::fs::write(project.join("new"), "")?;
    press(&mut client, KeyCode::Text, "x:w", false)?;
    press(&mut client, KeyCode::Enter, "", false)?;
    let view = view_until(&mut client, |view| {
        list(view).header == " changes on main (2) "
    })?;
    assert_eq!(list(&view).lines, [" M b", "?? new"]);

    // A pull shows the new text of a file that is open.
    git(&root, &["init", "-q", "--bare", "-b", "main", "remote"])?;
    git(&project, &["remote", "add", "origin", "../remote"])?;
    git(&project, &["checkout", "-q", "."])?;
    git(&project, &["push", "-q", "-u", "origin", "main"])?;
    git(&root, &["clone", "-q", "remote", "other"])?;
    std::fs::write(root.join("other").join("b"), "far\n")?;
    git(&root.join("other"), &["commit", "-qam", "far"])?;
    git(&root.join("other"), &["push", "-q", "origin", "main"])?;
    press(&mut client, KeyCode::Text, ":e!", false)?;
    let view = press(&mut client, KeyCode::Enter, "", false)?;
    assert_eq!(view.panes[1].lines[0], "22");
    press(&mut client, KeyCode::Text, ":pull", false)?;
    press(&mut client, KeyCode::Enter, "", false)?;
    let view = view_until(&mut client, |view| view.message != "git is working")?;
    assert_eq!(view.panes[1].lines[0], "far", "{}", view.message);
    assert!(!view.dirty);

    // Losing the host costs one answer and no text, and the next request starts it again.
    #[cfg(unix)]
    {
        press(&mut client, KeyCode::Text, "ofar", false)?;
        press(&mut client, KeyCode::Escape, "", false)?;
        kill_host(&child)?;
        press(&mut client, KeyCode::Text, "w", true)?;
        press(&mut client, KeyCode::Text, "jr", false)?;
        let view = view_until(&mut client, |view| {
            list(view).lines.concat().contains("no Git")
        })?;
        assert_eq!(view.panes[1].lines[..2], ["far", "far"]);
        press(&mut client, KeyCode::Text, "r", false)?;
        view_until(&mut client, |view| {
            list(view).header.starts_with(" changes on main")
        })?;

        // Lost in the middle of a commit: Git goes on alone, and NVide does not ask it again.
        std::fs::remove_file(root.join("hooks"))?;
        hook("pre-commit", "sleep 1; exit 1")?;
        press(&mut client, KeyCode::Text, ":commit lost", false)?;
        press(&mut client, KeyCode::Enter, "", false)?;
        view_until(&mut client, |_| root.join("hooks").exists())?;
        kill_host(&child)?;
        let view = view_until(&mut client, |view| view.message != "git is working")?;
        assert!(view.message.contains("no Git"), "{}", view.message);
        assert_eq!(view.panes[1].lines[..2], ["far", "far"]);
        // A command leaves the keys with the text.
        press(&mut client, KeyCode::Text, "w", true)?;
        press(&mut client, KeyCode::Text, "jr", false)?;
        view_until(&mut client, |view| {
            view.refresh_ms == 0 && list(view).header.starts_with(" changes on main")
        })?;
        std::thread::sleep(std::time::Duration::from_millis(1_200));
        assert_eq!(std::fs::read_to_string(root.join("hooks"))?, "pre-commit\n");

        // What waits behind a commit when the trust is withdrawn runs no program any more.
        std::fs::remove_file(root.join("hooks"))?;
        let filter = "echo ran >> ../filter; cat";
        git(&project, &["config", "filter.f.clean", filter])?;
        std::fs::write(project.join(".git/info/attributes"), "b filter=f\n")?;
        std::fs::write(project.join("b"), "raf\n")?;
        press(&mut client, KeyCode::Text, ":commit slow", false)?;
        press(&mut client, KeyCode::Enter, "", false)?;
        view_until(&mut client, |_| root.join("hooks").exists())?;
        press(&mut client, KeyCode::Text, "w", true)?;
        press(&mut client, KeyCode::Text, "jr", false)?;
        press(&mut client, KeyCode::Text, ":trust off", false)?;
        let view = press(&mut client, KeyCode::Enter, "", false)?;
        let _ = std::fs::remove_file(root.join("filter"));
        assert!(view.message.contains("no programs run"), "{}", view.message);
        let view = view_until(&mut client, |view| view.refresh_ms == 0)?;
        assert!(list(&view).lines.contains(&" M b".to_owned()), "{view:?}");
        assert!(!root.join("filter").exists());
        press(&mut client, KeyCode::Text, "u", false)?;
    }

    let view = {
        press(&mut client, KeyCode::Text, ":git", false)?;
        press(&mut client, KeyCode::Enter, "", false)?
    };
    assert!(!list(&view).header.contains("changes"));
    child.kill()?;
    child.wait()?;
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

/// Git sets such variables for an editor that it starts, for example from a linked worktree.
#[test]
fn writes_go_to_the_repository_that_is_shown() -> Result<(), Box<dyn Error>> {
    let root = std::env::temp_dir().join(format!("nvide-other-git-{}", std::process::id()));
    for name in ["project", "other"] {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        git(&directory, &["init", "-q", "-b", "main"])?;
        std::fs::write(directory.join("a"), "1\n")?;
    }
    let endpoint = test_endpoint("other-git")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let other = root.join("other/.git");
    let mut child = core_command(&endpoint, &root.join("state"))
        .env("GIT_DIR", &other)
        .env("GIT_WORK_TREE", root.join("other"))
        .env("GIT_INDEX_FILE", other.join("index"))
        .spawn()?;
    let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
    client.open(&schema::OpenRequest {
        trace_id: 1,
        size: SIZE,
        path: root.join("project").display().to_string(),
    })?;
    press(&mut client, KeyCode::Escape, "", false)?;
    for line in [":trust", ":git"] {
        press(&mut client, KeyCode::Text, line, false)?;
        press(&mut client, KeyCode::Enter, "", false)?;
    }
    let lists = |line: &'static str| {
        move |view: &schema::EditorView| view.panes.last().is_some_and(|list| list.lines == [line])
    };
    view_until(&mut client, lists("?? a"))?;
    press(&mut client, KeyCode::Text, "s", false)?;
    view_until(&mut client, lists("A  a"))?;
    assert!(root.join("project/.git/index").exists());
    assert!(!other.join("index").exists());
    child.kill()?;
    child.wait()?;
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
