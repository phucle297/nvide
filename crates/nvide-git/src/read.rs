//! What `gix` reads. Nothing here runs a program unless the project is trusted.

use gix::{
    bstr::ByteSlice,
    diff::index::Change,
    status::{index_worktree::iter::Summary, Item, UntrackedFiles},
    submodule::config::Ignore,
    Repository,
};
use nvide_ipc::schema::{FileState, GitFile, GitReply};
use std::{collections::BTreeMap, error::Error, path::Path};

const MAX_FILES: usize = 10_000;

/// Opens the repository around `directory`.
fn open(directory: &Path, trusted: bool) -> Result<Repository, Box<dyn Error>> {
    let mut repository = gix::discover(directory)?;
    if !trusted {
        // These programs would run on every file that looks changed.
        let mut config = repository.config_snapshot_mut();
        let filters = config.sections_and_ids_by_name("filter");
        let filters: Vec<_> = filters.into_iter().flatten().map(|(_, id)| id).collect();
        for id in filters {
            config.remove_section_by_id(id);
        }
        config.commit()?;
    }
    Ok(repository)
}

/// Lists the changed files in the order of their paths.
pub fn status(directory: &Path, trusted: bool) -> Result<GitReply, Box<dyn Error>> {
    let repository = open(directory, trusted)?;
    let root = repository.workdir().ok_or("the repository has no files")?;
    let branch = repository.head_name()?;
    let changes = repository
        .status(gix::progress::Discard)?
        .untracked_files(UntrackedFiles::Files)
        // A submodule has its own configuration, so its files are not looked at.
        .index_worktree_submodules(gix::status::Submodule::Given {
            ignore: Ignore::Dirty,
            check_dirty: false,
        })
        .index_worktree_rewrites(None)
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
        .into_iter(None)?;
    let mut files: BTreeMap<String, (FileState, FileState)> = BTreeMap::new();
    let mut complete = true;
    for change in changes {
        let change = change?;
        let path = change.location().to_str_lossy().into_owned();
        if files.len() == MAX_FILES && !files.contains_key(&path) {
            complete = false;
            break;
        }
        let (staged, unstaged) = files
            .entry(path)
            .or_insert((FileState::Unchanged, FileState::Unchanged));
        match change {
            Item::TreeIndex(change) => {
                *staged = match change {
                    Change::Addition { .. } => FileState::Added,
                    Change::Deletion { .. } => FileState::Deleted,
                    Change::Modification { .. } | Change::Rewrite { .. } => FileState::Modified,
                };
            }
            Item::IndexWorktree(change) => {
                *unstaged = match change.summary() {
                    Some(Summary::Removed) => FileState::Deleted,
                    Some(Summary::Added) => FileState::Untracked,
                    Some(Summary::IntentToAdd) => FileState::Added,
                    Some(Summary::Conflict) => FileState::Conflicted,
                    Some(_) => FileState::Modified,
                    None => FileState::Unchanged,
                };
            }
        }
    }
    let unchanged = (FileState::Unchanged, FileState::Unchanged);
    files.retain(|_, states| *states != unchanged);
    Ok(GitReply::Status {
        root: root.to_str().ok_or("the path is not UTF-8")?.to_owned(),
        branch: branch.map_or(String::new(), |name| name.shorten().to_string()),
        files: files
            .into_iter()
            .map(|(path, (staged, unstaged))| GitFile {
                path,
                staged,
                unstaged,
            })
            .collect(),
        complete,
    })
}
