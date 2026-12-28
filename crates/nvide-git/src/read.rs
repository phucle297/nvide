//! What `gix` reads. Nothing here runs a program unless the project is trusted.

use crate::diff::hunks;
use gix::{
    bstr::ByteSlice,
    diff::index::Change,
    filter::plumbing::pipeline::convert::ToGitOutcome,
    index::entry::Stage,
    status::{index_worktree::iter::Summary, Item, UntrackedFiles},
    submodule::config::Ignore,
    ObjectId, Repository,
};
use nvide_ipc::schema::{FileState, GitFile, GitReply};
use std::{
    collections::BTreeMap,
    error::Error,
    fs,
    io::{self, Read},
    path::{Component, Path},
};

const MAX_FILES: usize = 10_000;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Bounds one diff well below the NRPC payload limit.
const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;

/// Opens the repository around `directory`.
pub fn open(directory: &Path, trusted: bool) -> Result<Repository, Box<dyn Error>> {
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

/// Compares the disk with the index, or the index with the last commit when `staged`.
pub fn diff(
    directory: &Path,
    trusted: bool,
    path: &str,
    staged: bool,
) -> Result<GitReply, Box<dyn Error>> {
    let relative = inside(path)?;
    let repository = open(directory, trusted)?;
    let index = repository.index_or_empty()?;
    let name = path.as_bytes().as_bstr();
    let indexed = index.entry_by_path_and_stage(name, Stage::Unconflicted);
    let conflict = [Stage::Base, Stage::Ours, Stage::Theirs]
        .into_iter()
        .any(|stage| index.entry_by_path_and_stage(name, stage).is_some());
    if conflict {
        return Err("the file has conflicts".into());
    }
    let indexed = match indexed {
        Some(entry) if entry.mode.is_submodule() => return Err("this is a submodule".into()),
        Some(entry) => blob(&repository, entry.id)?,
        None => Vec::new(),
    };
    let (old, new) = if staged {
        let tree = repository.head_tree_id_or_empty()?.object()?.into_tree();
        let old = match tree.lookup_entry_by_path(relative)? {
            Some(entry) if entry.mode().is_blob_or_symlink() => {
                blob(&repository, entry.object_id())?
            }
            _ => Vec::new(),
        };
        (old, indexed)
    } else {
        (indexed, on_disk(&repository, &index, relative)?)
    };
    let hunks = hunks(text(&old)?, text(&new)?);
    let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
    if lines.map(|line| line.text.len() + 64).sum::<usize>() > MAX_DIFF_BYTES {
        return Err("the changes are too large to show".into());
    }
    Ok(GitReply::Diff(hunks))
}

/// Checks that a path stays below the root.
pub fn inside(path: &str) -> Result<&Path, &'static str> {
    let relative = Path::new(path);
    let mut parts = relative.components();
    if path.is_empty() || !parts.all(|part| matches!(part, Component::Normal(_))) {
        return Err("the path leaves the repository");
    }
    Ok(relative)
}

fn text(bytes: &[u8]) -> Result<&str, &'static str> {
    let text = std::str::from_utf8(bytes).ok();
    text.filter(|text| !text.contains('\0'))
        .ok_or("the file is binary or not UTF-8")
}

fn blob(repository: &Repository, id: ObjectId) -> Result<Vec<u8>, Box<dyn Error>> {
    if repository.find_header(id)?.size() > MAX_FILE_BYTES {
        return Err("the file is too large".into());
    }
    Ok(repository.find_object(id)?.detach().data)
}

/// The file as Git would store it. A file that is gone is empty.
fn on_disk(
    repository: &Repository,
    index: &gix::index::State,
    path: &Path,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let root = repository.workdir().ok_or("the repository has no files")?;
    let full = root.join(path);
    let kind = match fs::symlink_metadata(&full) {
        Ok(kind) => kind,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    if kind.is_symlink() {
        // Git stores where a link points.
        let target = fs::read_link(&full)?;
        let target = target.to_str().ok_or("the link is not UTF-8")?;
        return Ok(target.replace('\\', "/").into_bytes());
    }
    if !kind.is_file() {
        return Err("this is not a file".into());
    }
    if kind.len() > MAX_FILE_BYTES {
        return Err("the file is too large".into());
    }
    let (mut pipeline, _) = repository.filter_pipeline(None)?;
    let mut bytes = Vec::new();
    match pipeline.convert_to_git(fs::File::open(full)?, path, index)? {
        ToGitOutcome::Unchanged(file) => file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?,
        ToGitOutcome::Process(output) => output.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?,
        ToGitOutcome::Buffer(buffer) => buffer.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?,
    };
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("the file is too large".into());
    }
    Ok(bytes)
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
