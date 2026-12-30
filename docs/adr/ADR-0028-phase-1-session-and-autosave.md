# ADR-0028: Phase 1 sessions and autosave

- Status: Accepted
- Owner: Tech lead
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-25 the project owner directed this agent to implement, merge to `main`, and push without waiting for review. That directive permits implementation; it is not a review verdict.
- Date: 2026-12-25
- Extends: ADR-0002, ADR-0017, ADR-0024, ADR-0025

## Context

P1-R7 asks for restored buffers, cursors, and layout, safe autosave, and safe handling of corrupt or stale sessions. The write-ahead log with acknowledged edits is Phase 2 work (P2.3, P2-R7).

## Decision

- The core stores a session: open documents, tabs, windows, the primary cursor and scroll position of each tab, whether the explorer is shown, and text that was not saved. Terminals and undo history are not stored.
- A session belongs to the directory NVide was started for, or to the single file it was started with. A directory session is restored at every start. A single-file session exists for recovery only, so a normal exit removes it.
- The session is stored one second after the last key, at most ten seconds after the first unstored one, and when the UI disconnects. It is a snapshot, not a log: a crash can lose the text typed since the last snapshot. Unsaved text over 16 MiB is not stored. ADR-0029 replaces this rule and adds a log, so that no answered edit is lost.
- `:q!` and `:qa!` discard text, so the session they leave behind does not contain it. When the disk is too busy to replace the file in two seconds, the old text stays in the file, but is not restored.
- Storing does not wait for the disk, because a flush can take over a second while a build runs and would block typing. A power loss can therefore cost more than a crash. Creating or renaming a file can wait for a busy disk too, 7.8 seconds in one measurement, while adding to an open file took less than 0.1. So the core only adds to the session file, and another thread creates and removes files (ADR-0029).
- At the start the core waits for its session at most two seconds. After that the status line says that changes are not protected, and the core looks again each second. A session that comes later is restored when there is no unsaved text. It then replaces the open windows, and the status line says so. The terminal keeps the keys. That happens only when the window asks for a view and nobody is in the middle of typing, so a command that was begun never goes to another text. With unsaved text the screen stays, and the session is kept as `*.kept-<seconds>` and reported.
- Another thread saves a file, because creating, flushing, or renaming one can take longer than the five seconds after which the UI restarts a silent core. It writes a temporary file, waits until the disk has it, checks again that nobody changed the target, and only then replaces the target. A link is followed; a link whose file does not exist is refused. A power loss leaves the old or the new content.
- The saves of one request are waited for at most two seconds together. After that the status line says that the disk is still writing, and the core looks again each second. The text counts as unsaved until the file is replaced. Then the status line says that it is saved, and `BufWritePost` runs as soon as nobody is in the middle of typing. When the save fails, that is reported and the text stays unsaved. A command that is being typed covers the status line, so `:q!`, `:qa!`, and `:e!` stop once for a failure that was not shown before. A handler that saves the same file again gets no second event when that save is late.
- While a save runs, `:w` and `:e!` of the same document are refused, so an old text never replaces a newer one. Two documents are never saved to one file at the same time. `:wq` and `:q` do not close it. `:q!` and `:qa!` leave NVide, but the session keeps the text of that `:w`. NVide restores it when it is started for the same directory or file again. `:q!` that would close only a tab is refused, because nobody would hear of a failure.
- The list of trusted projects (ADR-0031) is saved the same way. Trust counts when the list is stored. Withdrawing it stops programs at once. While a change of trust is not stored, `:q` and `:qa` are refused, and `:q!` and `:qa!` can lose it. When it cannot be stored, that is reported like a failed save, and no programs run there until NVide or its core restarts, or `:trust` succeeds.
- A session file has a format version, and each record in it has a hash. ADR-0029 has the format. A file without any good session is renamed to `*.damaged-<seconds>`, reported, and never used.
- Unsaved text remembers the file content it started from. If the file changed since, the text is restored and `:w` refuses with the usual choice between `:w!` and `:e!`. A file that is gone and had no unsaved text is reported and its tab is dropped.
- Untitled text is restored as Untitled. NVide never picks a path for it.
- An operating-system file lock lets one editor hold a session. A second editor on the same project says so and keeps no session.
- Sessions are in `$XDG_STATE_HOME/nvide/sessions` or `~/.local/state/nvide/sessions`, and `%LOCALAPPDATA%\nvide\sessions` on Windows. On Unix only the user can read the directory. The text is not encrypted.
- Autosave writes changed files that have a path after a pause of `nvide.opt.autosave` milliseconds in normal mode. It is off by default. It runs the same events and checks as `:w`, tries once for each change, and never overwrites an external change.
- The core has no timer. `refreshMs` tells the UI when to ask again, and that request does the work.

## Alternatives

- Autosave on by default would write files the user did not ask to save.
- Asking at every start whether to restore interrupts the common case.
- A session inside the project directory could be committed by accident and could bring untrusted state.

## Pros/Cons

Pros: a core crash costs no edit that the session file has taken, and a slow save is waited for at most two seconds.

Cons: unsaved text is on disk in plain form, and saves and the session need a thread and states of their own. The file holds earlier snapshots until it is replaced.

## Consequences

The supervisor restarts a failed core and the session brings the text back.

## Migration

The format version lets a later release refuse or convert old files. Sessions of the first format are read, together with their log, and replaced by the second one. An older NVide does not see sessions of the second format and starts without one.

## Scalability

Work is proportional to unsaved text, which is bounded for each document.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-lead.md`](../reviews/8901cf0-phase1-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-independent.md`](../reviews/8901cf0-phase1-independent.md) |

Two later changes, which the project owner approved on 2026-12-29, had both verdicts before, AGREE by the same reviewers:

- The late session, at `91e3f5161617ce00616191c203e20601fb9f6b9c`: [lead](../reviews/91e3f51-session-file-lead.md), [independent](../reviews/91e3f51-session-file-independent.md).
- Saving on another thread and trust, at `bb83cb239fabf33d9422f6c6d79f913aabe14afc`: [lead](../reviews/bb83cb2-background-save-lead.md), [independent](../reviews/bb83cb2-background-save-independent.md).
