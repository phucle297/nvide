//! Reads repositories that the Git command line made.

use nvide_ipc::schema::{FileState, GitFile, GitReply};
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
    assert!(!ran.exists());
    assert!(files(&directory.0, true)?.1.contains(&changed));
    assert!(ran.exists());
    Ok(())
}
