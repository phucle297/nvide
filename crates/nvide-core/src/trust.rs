//! Which directories the user lets run programs (ADR-0031).

use crate::{
    document::{sync_directory, Replacement},
    session::{create_private, put, Values},
};
use nvide_ipc::FileLock;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const FILE: &str = "trusted";
/// How often and how long to wait for another editor that is changing the list.
const LOCK_RETRIES: u32 = 50;
const LOCK_WAIT: Duration = Duration::from_millis(10);

/// Whether `project` or a directory above it is trusted. Anything unclear is not trusted.
pub fn is_trusted(state: &Path, project: &Path) -> bool {
    let (Ok(project), Ok(trusted)) = (fs::canonicalize(project), read(state)) else {
        return false;
    };
    project.ancestors().any(|path| trusted.contains(path))
}

/// Trusts `project`, or withdraws the trust in it. Returns the directory without links.
pub fn set(state: &Path, project: &Path, trust: bool) -> io::Result<PathBuf> {
    let project = fs::canonicalize(project)?;
    create_private(state)?;
    let _lock = lock(state)?;
    let mut trusted = read(state)?;
    if trust {
        trusted.insert(project.clone());
    } else {
        trusted.remove(&project);
        if let Some(above) = project.ancestors().find(|path| trusted.contains(*path)) {
            let message = format!("{} above it is trusted", above.display());
            return Err(io::Error::other(message));
        }
    }
    let mut text = String::new();
    for path in &trusted {
        let path = path.to_str();
        put(
            &mut text,
            path.ok_or_else(|| io::Error::other("the path is not UTF-8"))?,
        );
    }
    let new = Replacement::write(&state.join(FILE), text.as_bytes())?;
    sync_directory(&new.replace()?);
    Ok(project)
}

fn lock(state: &Path) -> io::Result<FileLock> {
    for _ in 0..LOCK_RETRIES {
        if let Some(lock) = FileLock::try_lock(&state.join(format!("{FILE}.lock")))? {
            return Ok(lock);
        }
        thread::sleep(LOCK_WAIT);
    }
    Err(io::Error::other("another NVide is changing the list"))
}

fn read(state: &Path) -> io::Result<BTreeSet<PathBuf>> {
    let text = match fs::read_to_string(state.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error),
    };
    let mut values = Values(&text);
    let mut trusted = BTreeSet::new();
    while !values.0.is_empty() {
        let path = values.next().map(PathBuf::from);
        let path = path.filter(|path| path.is_absolute());
        trusted.insert(path.ok_or_else(|| io::Error::other("the list is damaged"))?);
    }
    Ok(trusted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_covers_what_is_below_and_can_be_withdrawn() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("nvide-trust-{}", std::process::id()));
        let (state, project) = (root.join("state"), root.join("project"));
        fs::create_dir_all(project.join("sub"))?;
        fs::create_dir_all(root.join("project-2"))?;
        assert!(!is_trusted(&state, &project));

        set(&state, &project.join("sub").join(".."), true)?;
        assert!(is_trusted(&state, &project) && is_trusted(&state, &project.join("sub")));
        assert!(!is_trusted(&state, &root) && !is_trusted(&state, &root.join("project-2")));
        assert!(!is_trusted(&state, &project.join("missing")));
        // Taking it away below a trusted directory would change nothing, so it says so.
        assert!(set(&state, &project.join("sub"), false).is_err());

        set(&state, &project, false)?;
        assert!(!is_trusted(&state, &project));
        set(&state, &project, true)?;
        fs::write(state.join(FILE), "9:/")?;
        assert!(
            !is_trusted(&state, &project),
            "a damaged list trusts nothing"
        );
        assert!(set(&state, &project, true).is_err());
        fs::remove_dir_all(root)
    }
}
