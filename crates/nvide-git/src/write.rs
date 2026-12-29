//! What the Git command line does, so that the user's settings, hooks, and helpers count. Only for
//! trusted projects.

use crate::read::{inside, open};
use nvide_ipc::schema::{GitReply, Hunk, LineKind};
use std::{
    env,
    error::Error,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

/// Takes a file, or one hunk of its diff, into the index or out of it.
pub fn stage(
    directory: &Path,
    path: &str,
    unstage: bool,
    hunk: Option<&Hunk>,
) -> Result<GitReply, Box<dyn Error>> {
    inside(path)?;
    match (hunk, unstage) {
        (None, false) => git(
            directory,
            &["--literal-pathspecs", "add", "--all", "--", path],
            "",
        ),
        (None, true) => git(
            directory,
            &["--literal-pathspecs", "reset", "--quiet", "--", path],
            "",
        ),
        (Some(hunk), _) => {
            // The names and the text come from Git, so no setting may change them.
            let mut arguments = vec!["apply", "--cached", "--whitespace=nowarn", "-p1"];
            if unstage {
                arguments.push("--reverse");
            }
            arguments.push("-");
            git(directory, &arguments, &patch(path, unstage, hunk)?)
        }
    }
}

/// Commits the index. Hooks and signing work as on the command line.
pub fn commit(directory: &Path, message: &str) -> Result<GitReply, Box<dyn Error>> {
    git(directory, &["commit", "--file=-"], message)
}

/// Pushes the branch to where the user configured. Never forces anything.
pub fn push(directory: &Path) -> Result<GitReply, Box<dyn Error>> {
    git(directory, &["push"], "")?;
    // Git says what it pushed among its errors and in many lines.
    Ok(GitReply::Done("pushed".to_owned()))
}

/// Pulls as the user configured. Conflicts stay in the files.
pub fn pull(directory: &Path) -> Result<GitReply, Box<dyn Error>> {
    git(directory, &["pull"], "")
}

/// One hunk as `git apply` reads it. `unstage` tells which side the index has now.
fn patch(path: &str, unstage: bool, hunk: &Hunk) -> Result<String, &'static str> {
    let has = |other| hunk.lines.iter().filter(|line| line.kind != other).count();
    let (old, new) = (has(LineKind::Added), has(LineKind::Removed));
    // The other hunks are not part of the patch, so both sides start where the index does.
    let (start, count) = if unstage {
        (hunk.new_start, new)
    } else {
        (hunk.old_start, old)
    };
    let start = start.saturating_sub(u32::from(count > 0));
    let number = |count: usize| start + u32::from(count > 0);
    let (a, b) = (quoted("a/", path), quoted("b/", path));
    let mut patch = format!("diff --git {a} {b}\n--- {a}\n+++ {b}\n");
    patch += &format!("@@ -{},{old} +{},{new} @@\n", number(old), number(new));
    let (mut old_ended, mut new_ended) = (false, false);
    for line in &hunk.lines {
        let (sign, in_old, in_new) = match line.kind {
            LineKind::Context => (' ', true, true),
            LineKind::Removed => ('-', true, false),
            LineKind::Added => ('+', false, true),
        };
        if (in_old && old_ended) || (in_new && new_ended) {
            return Err("the last line has no line end; take the changes around it too");
        }
        patch.push(sign);
        patch += &line.text;
        patch.push('\n');
        if line.unended {
            old_ended |= in_old;
            new_ended |= in_new;
            patch += "\\ No newline at end of file\n";
        }
    }
    Ok(patch)
}

/// A name in the way that Git writes unusual ones.
fn quoted(prefix: &str, path: &str) -> String {
    let mut name = String::from("\"");
    for byte in prefix.bytes().chain(path.bytes()) {
        match byte {
            b'"' | b'\\' => name.extend(['\\', byte.into()]),
            b' '..=b'~' => name.push(byte.into()),
            _ => name += &format!("\\{byte:03o}"),
        }
    }
    name.push('"');
    name
}

/// Runs Git at the root of the repository with the user's environment. There is nobody to answer
/// a question in a terminal, so nothing may ask there. Returns the first line of the output, or
/// everything that was said when it failed.
fn git(directory: &Path, arguments: &[&str], input: &str) -> Result<GitReply, Box<dyn Error>> {
    let repository = open(directory, true)?;
    let root = repository.workdir().ok_or("the repository has no files")?;
    // Git searches again from there, and `core.worktree` can name the files of another repository.
    let found = open(root, true).and_then(|found| Ok(found.git_dir().canonicalize()?));
    if found.ok() != Some(repository.git_dir().canonicalize()?) {
        return Err("the files of this repository are in another place; use Git there".into());
    }
    let mut command = Command::new("git");
    command
        .args(arguments)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        // A pull that merges takes the message that Git proposes.
        .env("GIT_MERGE_AUTOEDIT", "no")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if env::var_os("SSH_ASKPASS_REQUIRE").is_none() {
        command.env("SSH_ASKPASS_REQUIRE", "force");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("git does not start: {error}"))?;
    if let Some(mut pipe) = child.stdin.take() {
        // A command that ends early says why itself.
        let _ = pipe.write_all(input.as_bytes());
    }
    let output = child.wait_with_output()?;
    if output.status.success() {
        let said = String::from_utf8_lossy(&output.stdout);
        return Ok(GitReply::Done(said.lines().next().unwrap_or("").to_owned()));
    }
    let said = [output.stderr, output.stdout].concat();
    let said = String::from_utf8_lossy(&said).trim().to_owned();
    if said.is_empty() {
        Err(format!("git failed: {}", output.status).into())
    } else {
        Err(said.into())
    }
}
