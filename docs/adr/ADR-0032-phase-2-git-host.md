# ADR-0032: Phase 2 Git host

- Status: Accepted
- Owner: Core owner
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-28 the project owner directed this agent to continue with Git before the Phase 1 exit gates close. That directive permits implementation; it is not a review verdict.
- Date: 2026-12-28
- Extends: ADR-0011, ADR-0016, ADR-0017, ADR-0031. Serves P2-R4

## Context

The Architecture fixes a hybrid: gitoxide reads, and the Git command line writes, in a process of its own. ADR-0016 fixes the trust rule: status and diff may run in an untrusted project, and no write or hook may. The user's configuration, hooks, and credential helpers must keep working.

## Decision

### Process

- `nvide-git` is a host process like `nvide-lang`. It depends only on `nvide-ipc`, and a background thread of the core starts and asks it in the same way. It starts when the user first asks for something about Git. A host that ends is started again by the next request, so it needs no backoff and no budget.
- NRPC 1.3 adds one request and one reply between the core and the host. The host does one thing at a time and answers when it is done.
- The core names the repository's directory and says with every request whether the project is trusted. The host refuses a write without that, so one missed check in the core runs nothing. `:trust off` also counts for requests that still wait. A write that already runs goes on to its end.
- The project is the directory NVide was opened for, and its repository can begin above it. Trusting the project allows the hooks and settings of that repository.
- The host drops variables such as `GIT_DIR` that choose a repository, so that reads and writes go to the one the project is in. It refuses to write when `core.worktree` puts the files where Git finds another repository.

### Reads

- `gix` reads the status and the diffs. The version is the last one that supports Rust 1.82.
- A repository can name programs in its configuration, such as `filter.*.clean`. In an untrusted project the host drops these before it reads anything. Files that need such a filter can then look changed.
- External diff and text conversion programs never run.
- Diffs compare the index with the files on the disk, or the last commit with the index. Text that is not saved is not part of them.
- At most 10,000 changed files are listed, and a file over 16 MiB or a binary one has no diff.

### Writes

- Staging and unstaging make a patch from the chosen hunks or lines, and `git apply --cached` puts it into the index. A patch that no longer fits is refused by Git and changes nothing. When another program changed the index meanwhile, Git may find the same lines at another place; the list shows the result.
- Commit, push, and pull run `git` in the repository with the user's environment, so hooks, signing, and credential helpers work.
- There is no terminal to ask in. Git is told not to prompt, and what it says when it fails is shown.
- Pull is `git pull` with the user's settings. Conflicts are left in the files, as on the command line. Open files without unsaved changes are read again.
- One write runs at a time. NVide never forces a push, discards changes, or repeats a write whose answer was lost.

### Use

| Keys or command | Action |
| --- | --- |
| `:git` | show or hide the changed files |
| `Enter` in the list | show the diff of the file |
| `Tab` in a diff | change between what is staged and what is not |
| `Esc` or `q` in a diff | return to the list |
| `o` in the list or a diff | open the file, from a diff at the same line |
| `r` in the list | read the changes again; saving a file does so too |
| `s`, `u` in the list | stage or unstage the file |
| `s`, `u` in a diff | stage or unstage the changed line at the selection, or the hunk when that is its first row or an unchanged line |
| `:commit message` | commit what is staged |
| `:push`, `:pull` | run them with the user's settings |

## Alternatives

- Reading with the command line would run configured filters in untrusted projects, and its output differs between versions.
- Writing the index with `gix` would save a process, but `git apply` already checks that a patch fits.
- Git inside the core would be less code, but a damaged repository or a slow disk would stop typing.

## Pros/Cons

Pros: looking at a project runs none of its programs, and writes behave as on the command line.

Cons: two ways to reach a repository, and Git must be installed for writes.

## Consequences

Packages must install `nvide-git` beside `nvide-core`.

## Migration

A remote agent can run the host and answer the same messages. Writes can move to `gix` one by one.

## Scalability

The status reads every directory of the project that is not ignored. It runs only when asked for and never holds up the editor.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-lead.md`](../reviews/d73a565-phase2-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-independent.md`](../reviews/d73a565-phase2-independent.md) |
