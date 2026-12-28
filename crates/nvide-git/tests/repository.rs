//! Reads repositories that the Git command line made.

use nvide_ipc::schema::{FileState, GitFile, GitReply, LineKind};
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
