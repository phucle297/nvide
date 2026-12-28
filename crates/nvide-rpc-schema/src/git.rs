//! NRPC 1.3 messages between the core and the Git host.

use crate::{
    editor::{length, text},
    nrpc_capnp::{self, git_reply, git_request},
    SchemaError,
};
use capnp::{message::ReaderOptions, serialize};
use std::io::Cursor;

pub use nrpc_capnp::{FileState, LineKind};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitRequest {
    /// The user lets programs run in the project.
    pub trusted: bool,
    pub action: GitAction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitAction {
    Status,
    Diff {
        path: String,
        /// The index compared with the last commit, and not the disk with the index.
        staged: bool,
    },
    /// Changes the index. Only a trusted project may ask for this and what follows.
    Stage {
        path: String,
        unstage: bool,
        /// The changes to take from the diff, or `None` for the whole file.
        hunk: Option<Hunk>,
    },
    /// Commits the index with this message.
    Commit(String),
    /// With the remote and the branch that the user configured.
    Push,
    Pull,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitFile {
    /// Relative to the root, with forward slashes.
    pub path: String,
    /// The index compared with the last commit.
    pub staged: FileState,
    /// The disk compared with the index.
    pub unstaged: FileState,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Without the line feed.
    pub text: String,
    /// The file ends here without a line feed.
    pub unended: bool,
}

/// Changed lines that are close together. Lines are counted from one, and a side without lines is
/// named by the line before it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hunk {
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitReply {
    Status {
        root: String,
        /// Empty when no branch is checked out.
        branch: String,
        files: Vec<GitFile>,
        complete: bool,
    },
    Diff(Vec<Hunk>),
    Failure(String),
    /// What the command said.
    Done(String),
}

pub fn encode_git_request(request: &GitRequest) -> Result<Vec<u8>, SchemaError> {
    let mut message = capnp::message::Builder::new_default();
    let mut root = message.init_root::<git_request::Builder<'_>>();
    root.set_trusted(request.trusted);
    match &request.action {
        GitAction::Status => root.set_status(()),
        GitAction::Push => root.set_push(()),
        GitAction::Pull => root.set_pull(()),
        GitAction::Commit(message) => root.set_commit(message.as_str()),
        GitAction::Diff { path, staged } => {
            let mut diff = root.init_diff();
            diff.set_path(path.as_str());
            diff.set_staged(*staged);
        }
        GitAction::Stage {
            path,
            unstage,
            hunk,
        } => {
            let mut stage = root.init_stage();
            stage.set_path(path.as_str());
            stage.set_unstage(*unstage);
            if let Some(hunk) = hunk {
                set_hunk(stage.init_hunk(), hunk)?;
            }
        }
    }
    Ok(serialize::write_message_to_words(&message))
}

fn set_hunk(mut item: nrpc_capnp::hunk::Builder<'_>, hunk: &Hunk) -> Result<(), SchemaError> {
    item.set_old_start(hunk.old_start);
    item.set_new_start(hunk.new_start);
    let mut lines = item.init_lines(length(hunk.lines.len())?);
    for (index, line) in (0..).zip(&hunk.lines) {
        let mut item = lines.reborrow().get(index);
        item.set_kind(line.kind);
        item.set_text(line.text.as_str());
        item.set_unended(line.unended);
    }
    Ok(())
}

fn read_hunk(hunk: nrpc_capnp::hunk::Reader<'_>) -> Result<Hunk, SchemaError> {
    let lines = hunk.get_lines()?.iter().map(|line| {
        Ok(DiffLine {
            kind: line.get_kind().map_err(|_| SchemaError::UnknownEnum)?,
            text: text(line.get_text())?,
            unended: line.get_unended(),
        })
    });
    Ok(Hunk {
        old_start: hunk.get_old_start(),
        new_start: hunk.get_new_start(),
        lines: lines.collect::<Result<_, SchemaError>>()?,
    })
}

pub fn decode_git_request(bytes: &[u8]) -> Result<GitRequest, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<git_request::Reader<'_>>()?;
    Ok(GitRequest {
        trusted: root.get_trusted(),
        action: match root.which().map_err(|_| SchemaError::UnknownEnum)? {
            git_request::Status(()) => GitAction::Status,
            git_request::Push(()) => GitAction::Push,
            git_request::Pull(()) => GitAction::Pull,
            git_request::Commit(message) => GitAction::Commit(text(message)?),
            git_request::Diff(diff) => GitAction::Diff {
                path: text(diff.get_path())?,
                staged: diff.get_staged(),
            },
            git_request::Stage(stage) => GitAction::Stage {
                path: text(stage.get_path())?,
                unstage: stage.get_unstage(),
                hunk: if stage.has_hunk() {
                    Some(read_hunk(stage.get_hunk()?)?)
                } else {
                    None
                },
            },
        },
    })
}

pub fn encode_git_reply(reply: &GitReply) -> Result<Vec<u8>, SchemaError> {
    let mut message = capnp::message::Builder::new_default();
    let mut root = message.init_root::<git_reply::Builder<'_>>();
    match reply {
        GitReply::Status {
            root: directory,
            branch,
            files,
            complete,
        } => {
            let mut status = root.init_status();
            status.set_root(directory.as_str());
            status.set_branch(branch.as_str());
            status.set_complete(*complete);
            let mut list = status.init_files(length(files.len())?);
            for (index, file) in (0..).zip(files) {
                let mut item = list.reborrow().get(index);
                item.set_path(file.path.as_str());
                item.set_staged(file.staged);
                item.set_unstaged(file.unstaged);
            }
        }
        GitReply::Diff(hunks) => {
            let mut list = root.init_diff(length(hunks.len())?);
            for (index, hunk) in (0..).zip(hunks) {
                set_hunk(list.reborrow().get(index), hunk)?;
            }
        }
        GitReply::Failure(reason) => root.set_failure(reason.as_str()),
        GitReply::Done(message) => root.set_done(message.as_str()),
    }
    Ok(serialize::write_message_to_words(&message))
}

pub fn decode_git_reply(bytes: &[u8]) -> Result<GitReply, SchemaError> {
    let message = serialize::read_message(&mut Cursor::new(bytes), ReaderOptions::new())?;
    let root = message.get_root::<git_reply::Reader<'_>>()?;
    Ok(match root.which().map_err(|_| SchemaError::UnknownEnum)? {
        git_reply::Status(status) => {
            let files = status.get_files()?.iter().map(|file| {
                Ok(GitFile {
                    path: text(file.get_path())?,
                    staged: file.get_staged().map_err(|_| SchemaError::UnknownEnum)?,
                    unstaged: file.get_unstaged().map_err(|_| SchemaError::UnknownEnum)?,
                })
            });
            GitReply::Status {
                root: text(status.get_root())?,
                branch: text(status.get_branch())?,
                files: files.collect::<Result<_, SchemaError>>()?,
                complete: status.get_complete(),
            }
        }
        git_reply::Diff(hunks) => {
            let hunks = hunks?.iter().map(read_hunk);
            GitReply::Diff(hunks.collect::<Result<_, SchemaError>>()?)
        }
        git_reply::Failure(reason) => GitReply::Failure(text(reason)?),
        git_reply::Done(message) => GitReply::Done(text(message)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_messages_roundtrip() -> Result<(), SchemaError> {
        let hunk = Hunk {
            old_start: 1,
            new_start: 2,
            lines: vec![DiffLine {
                kind: LineKind::Removed,
                text: "é\r".to_owned(),
                unended: true,
            }],
        };
        for action in [
            GitAction::Status,
            GitAction::Push,
            GitAction::Pull,
            GitAction::Commit("é\n".to_owned()),
            GitAction::Diff {
                path: "é".to_owned(),
                staged: true,
            },
            GitAction::Stage {
                path: "é".to_owned(),
                unstage: true,
                hunk: None,
            },
            GitAction::Stage {
                path: "a".to_owned(),
                unstage: false,
                hunk: Some(hunk.clone()),
            },
        ] {
            let request = GitRequest {
                trusted: true,
                action,
            };
            assert_eq!(decode_git_request(&encode_git_request(&request)?)?, request);
        }
        for reply in [
            GitReply::Status {
                root: "/é".to_owned(),
                branch: "main".to_owned(),
                files: vec![GitFile {
                    path: "a".to_owned(),
                    staged: FileState::Added,
                    unstaged: FileState::Modified,
                }],
                complete: true,
            },
            GitReply::Diff(vec![hunk]),
            GitReply::Failure("no".to_owned()),
            GitReply::Done("yes".to_owned()),
        ] {
            assert_eq!(decode_git_reply(&encode_git_reply(&reply)?)?, reply);
        }
        assert!(decode_git_request(&[]).is_err());
        assert!(decode_git_reply(&[1]).is_err());
        Ok(())
    }
}
