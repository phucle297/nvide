//! Reads repositories that the Git command line made.

use nvide_ipc::schema::{FileState, GitFile, GitReply, Hunk, LineKind};
use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type TestResult = Result<(), Box<dyn Error>>;

/// A new directory that is gone after the test.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let path = env::temp_dir().join(format!("nvide-git-{name}-{}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(fs::canonicalize(path)?))
    }

    fn git(&self, arguments: &[&str]) -> TestResult {
        let output = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(arguments)
            .current_dir(&self.0)
            .output()?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into())
        }
    }

    /// The file as the index has it.
    fn index(&self, name: &str) -> Result<String, Box<dyn Error>> {
        let output = Command::new("git")
            .args(["show", &format!(":{name}")])
            .current_dir(&self.0)
            .output()?;
        Ok(String::from_utf8(output.stdout)?)
    }

    fn write(&self, name: &str, text: &str) -> TestResult {
        Ok(fs::write(self.0.join(name), text)?)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn files(directory: &Path, trusted: bool) -> Result<(String, Vec<GitFile>), Box<dyn Error>> {
    match nvide_git::status(directory, trusted)? {
        GitReply::Status {
            branch,
            files,
            complete: true,
            ..
        } => Ok((branch, files)),
        other => Err(format!("{other:?}").into()),
    }
}

fn file(path: &str, staged: FileState, unstaged: FileState) -> GitFile {
    GitFile {
        path: path.to_owned(),
        staged,
        unstaged,
    }
}

#[test]
fn the_status_tells_staged_from_unstaged() -> TestResult {
    use FileState::{Added, Conflicted, Deleted, Modified, Unchanged, Untracked};
    let directory = Directory::new("status")?;
    assert!(nvide_git::status(&directory.0, true).is_err());
    directory.git(&["init", "-q", "-b", "main"])?;
    directory.write("both", "1\n")?;
    directory.git(&["add", "both"])?;
    // There is no commit yet.
    let expected = vec![file("both", Added, Unchanged)];
    assert_eq!(files(&directory.0, false)?, ("main".to_owned(), expected));
    for name in ["gone", "old", "same", ".gitignore"] {
        directory.write(name, "ignored\n")?;
    }
    directory.git(&["add", "."])?;
    directory.git(&["commit", "-qm", "one"])?;
    assert_eq!(files(&directory.0, false)?.1, []);

    directory.write("both", "2\n")?;
    directory.git(&["add", "both"])?;
    directory.write("both", "33\n")?;
    fs::remove_file(directory.0.join("gone"))?;
    directory.git(&["mv", "old", "new"])?;
    fs::create_dir(directory.0.join("é"))?;
    directory.write("é/x", "")?;
    directory.write("ignored", "")?;
    let expected = [
        file("both", Modified, Modified),
        file("gone", Unchanged, Deleted),
        file("new", Added, Unchanged),
        file("old", Deleted, Unchanged),
        file("é/x", Unchanged, Untracked),
    ];
    // From a directory below the root the paths stay the same.
    assert_eq!(files(&directory.0.join("é"), false)?.1, expected);

    directory.git(&["add", "."])?;
    directory.git(&["commit", "-qm", "two"])?;
    directory.git(&["checkout", "-q", "-b", "other", "HEAD~1"])?;
    directory.write("both", "4\n")?;
    directory.git(&["commit", "-qam", "three"])?;
    assert!(directory.git(&["merge", "-q", "main"]).is_err());
    let (branch, list) = files(&directory.0, false)?;
    assert_eq!(branch, "other");
    let both = list.iter().find(|file| file.path == "both");
    assert_eq!(both.map(|file| file.unstaged), Some(Conflicted));
    assert!(changes(&directory.0, "both", false).is_err());
    Ok(())
}

/// The changed lines with their signs, without the unchanged ones.
fn changes(directory: &Path, path: &str, staged: bool) -> Result<Vec<String>, String> {
    let reply = nvide_git::diff(directory, false, path, staged);
    let GitReply::Diff(hunks) = reply.map_err(|error| error.to_string())? else {
        return Err("no diff".to_owned());
    };
    let lines = hunks.into_iter().flat_map(|hunk| hunk.lines);
    let lines = lines.filter_map(|line| match line.kind {
        LineKind::Context => None,
        LineKind::Removed => Some(format!("-{}", line.text)),
        LineKind::Added => Some(format!("+{}", line.text)),
    });
    Ok(lines.collect())
}

#[test]
fn a_diff_compares_the_disk_the_index_and_the_last_commit() -> TestResult {
    let directory = Directory::new("diff")?;
    let root = &directory.0;
    directory.git(&["init", "-q"])?;
    directory.git(&["config", "core.autocrlf", "true"])?;
    fs::create_dir(root.join("é"))?;
    directory.write("é/a", "1\n2\n")?;
    directory.git(&["add", "."])?;
    // Without a commit everything in the index is new.
    assert_eq!(changes(root, "é/a", true)?, ["+1", "+2"]);
    directory.git(&["commit", "-qm", "one"])?;
    directory.write("é/a", "1\n3\n")?;
    directory.git(&["add", "."])?;
    // Git stores this without the carriage returns, so they are no change.
    directory.write("é/a", "1\r\n4\r\n")?;
    assert_eq!(changes(&root.join("é"), "é/a", true)?, ["-2", "+3"]);
    assert_eq!(changes(root, "é/a", false)?, ["-3", "+4"]);
    fs::remove_file(root.join("é/a"))?;
    assert_eq!(changes(root, "é/a", false)?, ["-1", "-3"]);
    directory.write("new", "x")?;
    assert_eq!(changes(root, "new", false)?, ["+x"]);
    assert_eq!(changes(root, "new", true)?, [""; 0]);

    directory.write("binary", "a\0")?;
    for path in ["binary", "é", "../a", "/a", ""] {
        assert!(changes(root, path, false).is_err(), "{path}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/passwd", root.join("link"))?;
        assert_eq!(changes(root, "link", false)?, ["+/etc/passwd"]);
    }
    Ok(())
}

fn hunks(directory: &Path, path: &str, staged: bool) -> Result<Vec<Hunk>, Box<dyn Error>> {
    match nvide_git::diff(directory, true, path, staged)? {
        GitReply::Diff(hunks) => Ok(hunks),
        other => Err(format!("{other:?}").into()),
    }
}

#[test]
fn hunks_and_files_go_into_the_index_and_out_of_it() -> TestResult {
    let directory = Directory::new("stage")?;
    let root = &directory.0;
    // Windows has no quotes in names.
    let name = if cfg!(windows) { "é b" } else { "é \"b" };
    directory.git(&["init", "-q"])?;
    directory.git(&["config", "apply.whitespace", "fix"])?;
    // The same few lines again and again, so Git would not notice a wrong place.
    let same = |lines: std::ops::Range<usize>| -> String {
        lines.map(|line| format!("{}\n", line % 5)).collect()
    };
    let old = same(0..30);
    directory.write(name, &old)?;
    nvide_git::stage(root, name, false, None)?;
    assert_eq!(directory.index(name)?, old);
    nvide_git::stage(root, name, true, None)?;
    assert_eq!(
        files(root, true)?.1,
        [file(name, FileState::Unchanged, FileState::Untracked)]
    );
    directory.git(&["add", "."])?;
    directory.git(&["commit", "-qm", "one"])?;

    let new = format!("a\nb \n{}c\n{}é", same(0..10), same(10..30));
    directory.write(name, &new)?;
    let found = hunks(root, name, false)?;
    assert_eq!(found.len(), 3);
    // The last one first, and the middle one alone.
    nvide_git::stage(root, name, false, Some(&found[2]))?;
    assert_eq!(directory.index(name)?, format!("{}é", same(0..30)));
    nvide_git::stage(root, name, false, Some(&hunks(root, name, false)?[1]))?;
    assert_eq!(directory.index(name)?.find('c'), Some(20));
    nvide_git::stage(root, name, false, Some(&hunks(root, name, false)?[0]))?;
    assert_eq!(directory.index(name)?, new);
    // What is there already does not fit again, and changes nothing.
    assert!(nvide_git::stage(root, name, false, Some(&found[0])).is_err());
    assert_eq!(directory.index(name)?, new);

    let staged = hunks(root, name, true)?;
    assert_eq!(staged.len(), 3);
    nvide_git::stage(root, name, true, Some(&staged[1]))?;
    assert_eq!(directory.index(name)?, format!("a\nb \n{}é", same(0..30)));
    nvide_git::stage(root, name, true, None)?;
    assert_eq!(directory.index(name)?, old);

    fs::remove_file(root.join(name))?;
    nvide_git::stage(root, name, false, None)?;
    assert_eq!(
        files(root, true)?.1,
        [file(name, FileState::Deleted, FileState::Unchanged)]
    );
    assert!(nvide_git::stage(root, "../a", false, None).is_err());
    Ok(())
}

#[test]
fn a_commit_runs_the_hooks_and_says_why_it_failed() -> TestResult {
    let directory = Directory::new("commit")?;
    let root = &directory.0;
    directory.git(&["init", "-q", "-b", "main"])?;
    for (name, value) in [
        ("user.name", "t"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        directory.git(&["config", name, value])?;
    }
    let failure = nvide_git::commit(root, "none")
        .err()
        .ok_or("an empty commit")?;
    assert!(
        failure.to_string().contains("nothing to commit"),
        "{failure}"
    );
    directory.write("a.x", "")?;
    // A name is no pattern here, but it is one in a hook.
    assert!(nvide_git::stage(root, "*.x", false, None).is_err());
    nvide_git::stage(root, "a.x", false, None)?;
    let hook = root.join(".git").join("hooks").join("pre-commit");
    fs::create_dir_all(root.join(".git").join("hooks"))?;
    fs::write(
        &hook,
        "#!/bin/sh\ngit diff --cached --name-only -- '*.x'\necho two >&2\nexit 1\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    }
    let failure = nvide_git::commit(root, "a")
        .err()
        .ok_or("the hook did not run")?;
    let failure = failure.to_string();
    assert!(
        failure.contains("a.x") && failure.contains("two"),
        "{failure}"
    );
    fs::remove_file(hook)?;
    let GitReply::Done(said) = nvide_git::commit(root, "# é \"quoted\"")? else {
        return Err("no answer".into());
    };
    assert!(
        said.starts_with("[main") && said.ends_with("# é \"quoted\""),
        "{said}"
    );
    assert_eq!(files(root, true)?.1, []);
    Ok(())
}

#[test]
fn a_branch_is_pushed_and_pulled_and_conflicts_stay_in_the_files() -> TestResult {
    let directory = Directory::new("remote")?;
    directory.git(&["init", "-q", "--bare", "-b", "main", "remote"])?;
    for name in ["one", "two"] {
        directory.git(&["clone", "-q", "remote", name])?;
        for (key, value) in [
            ("user.name", "t"),
            ("user.email", "t@example.com"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("pull.rebase", "false"),
            ("push.default", "current"),
        ] {
            directory.git(&["-C", name, "config", key, value])?;
        }
        directory.git(&["-C", name, "checkout", "-q", "-B", "main"])?;
    }
    let (one, two) = (directory.0.join("one"), directory.0.join("two"));
    let save = |name: &Path, text: &str| -> TestResult {
        fs::write(name.join("a"), text)?;
        nvide_git::stage(name, "a", false, None)?;
        nvide_git::commit(name, text)?;
        Ok(())
    };
    save(&one, "1\n")?;
    assert_eq!(nvide_git::push(&one)?, GitReply::Done("pushed".to_owned()));
    directory.git(&["-C", "two", "config", "branch.main.remote", "origin"])?;
    directory.git(&[
        "-C",
        "two",
        "config",
        "branch.main.merge",
        "refs/heads/main",
    ])?;
    nvide_git::pull(&two)?;
    assert_eq!(fs::read_to_string(two.join("a"))?, "1\n");

    save(&one, "2\n")?;
    nvide_git::push(&one)?;
    save(&two, "3\n")?;
    // The remote has something newer, and nothing is forced.
    let failure = nvide_git::push(&two).err().ok_or("the push was forced")?;
    assert!(failure.to_string().contains("rejected"), "{failure}");
    assert!(nvide_git::pull(&two).is_err());
    assert!(fs::read_to_string(two.join("a"))?.contains("<<<<<<<"));
    assert_eq!(
        files(&two, true)?.1,
        [file("a", FileState::Unchanged, FileState::Conflicted)]
    );
    // A merge without conflicts asks for no message.
    save(&two, "4\n")?;
    nvide_git::push(&two)?;
    fs::write(one.join("b"), "")?;
    nvide_git::stage(&one, "b", false, None)?;
    nvide_git::commit(&one, "b")?;
    directory.git(&["-C", "one", "branch", "-q", "--set-upstream-to=origin/main"])?;
    nvide_git::pull(&one)?;
    assert_eq!(fs::read_to_string(one.join("a"))?, "4\n");
    Ok(())
}

#[test]
fn a_repository_runs_no_program_before_it_is_trusted() -> TestResult {
    let directory = Directory::new("filter")?;
    let name = directory.0.file_name().ok_or("no name")?.to_owned();
    directory.git(&["init", "-q"])?;
    directory.write("a", "1\n")?;
    directory.git(&["add", "a"])?;
    directory.git(&["commit", "-qm", "one"])?;
    let ran = directory.0.join("ran");
    // Without a link in the path, which Windows would start with characters the shell reads.
    let mark = format!(
        "echo > \"{}\"; cat",
        env::temp_dir().join(&name).join("ran").display()
    );
    directory.git(&["config", "filter.f.clean", &mark.replace('\\', "/")])?;
    directory.write(".gitattributes", "a filter=f\n")?;
    // The same length, so the content has to be read.
    directory.write("a", "2\n")?;
    let changed = file("a", FileState::Unchanged, FileState::Modified);
    assert!(files(&directory.0, false)?.1.contains(&changed));
    assert_eq!(changes(&directory.0, "a", false)?, ["-1", "+2"]);
    assert!(!ran.exists());
    assert!(files(&directory.0, true)?.1.contains(&changed));
    assert!(ran.exists());
    Ok(())
}

#[test]
fn nothing_is_written_to_a_repository_that_core_worktree_leads_to() -> TestResult {
    let (project, other) = (Directory::new("project")?, Directory::new("other")?);
    for directory in [&project, &other] {
        directory.git(&["init", "-q"])?;
        directory.write("a", "1\n")?;
    }
    let place = other.0.display().to_string().replace('\\', "/");
    project.git(&["config", "core.worktree", &place])?;
    assert!(nvide_git::stage(&project.0, "a", false, None).is_err());
    assert!(nvide_git::commit(&project.0, "one").is_err());
    assert!(!other.0.join(".git/index").exists());

    // A directory of the project itself is fine, and so is a linked worktree.
    fs::create_dir(project.0.join("src"))?;
    project.write("src/b", "1\n")?;
    let place = project.0.join("src").display().to_string();
    project.git(&["config", "core.worktree", &place.replace('\\', "/")])?;
    nvide_git::stage(&project.0, "b", false, None)?;
    assert!(project.0.join(".git/index").exists());

    other.git(&["add", "a"])?;
    other.git(&["commit", "-qm", "one"])?;
    other.git(&["worktree", "add", "-q", "linked"])?;
    other.write("linked/a", "2\n")?;
    let linked = other.0.join("linked");
    nvide_git::stage(&linked, "a", false, None)?;
    let staged = file("a", FileState::Modified, FileState::Unchanged);
    assert_eq!(files(&linked, true)?.1, [staged]);
    Ok(())
}
