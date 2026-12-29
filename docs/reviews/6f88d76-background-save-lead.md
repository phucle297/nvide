# Background save review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (the change of ADR-0028 and its code) and phase lead (the ledger), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `6f88d760cb5be6725e41e8514bdc2342aaac4829`
- Review scope: the range `6bcda88..6f88d76`: (1) the change of ADR-0028, (2) the code and tests against it, (3) the changed rows and open points of `docs/evidence/phase-2.md`. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **DISAGREE** for all three items, because of B14 and B15

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-save-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory and the real core. A preloaded library let single calls on files of the project take 5 seconds (creating, flushing, renaming, flushing the directory), or fail with an I/O error after 3 seconds. The client asked for a view only when `refresh_ms` said so.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 77 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Reproductions in the copy | below |

## Blockers

### B14. A save that fails while `:q!` is typed loses the text, and the window never shows the failure

`crates/nvide-core/src/workspace.rs`, `hear_saves` and `close_tab`. A failure stops `:q!` only when it is heard by the Enter that runs the command. Every earlier request hears it too: the keys `:`, `q`, and `!`, and the view between them. Then the save is over, the next key clears the message, and Enter discards the text.

Reproduced with the real core, for a single file and for a directory:

1. `:w` takes long. `:q` answers "the disk is still writing the last save; :q! leaves and keeps the text for the next start".
2. I typed `:` and `q`. The save failed, and the next view said "not saved: … Input/output error".
3. I typed `!` and Enter. The core left. The file had the old content, and the next start had no unsaved text.

In the window the message of step 2 is not visible at all: `status_line` in `crates/nvide-ui/src/lib.rs` shows only the command line while a command is typed. So NVide promised to keep the text, lost it, and told nobody.

ADR-0028 says that `:q!` during a save keeps the text, and refuses `:q!` for a tab "because nobody would hear of a failure". The same must hold here. For example, a failure can stay until it was shown outside of a command, or `:q!` can stop once for each failure that came since the last finished command. By reading, `:qa!` has the same gap.

`who_discards_text_hears_first_that_its_save_failed` sends `:q!` before the failure and only Enter after it, so it does not see this.

### B15. Two documents that are saved to one new file overwrite each other, and both are "saved"

`crates/nvide-core/src/document.rs`, `write`. The check "already exists" runs on the thread of each save. Nothing looks whether another document of the same core is being saved to that path. While the rename of the first one is slow, the check of the second one finds no file.

Reproduced without `!`: `a.txt` with the unsaved text `precious old`, then `:w c.txt`, which was slow. In `b.txt`, `:w c.txt`. After that:

- The status line said "saved …/c.txt" twice.
- `c.txt` had the text of `b.txt`. `precious old` was in no file.
- Both documents had the path `c.txt` and counted as saved. `:qa` left without a question.

Before this change the saves of one core ran one after the other, and the second one was refused with "already exists". On a fast disk it still is. A save to a path that another document is being saved to has to be refused. `load` has the same gap by reading: `:e c.txt` during the first save opens a second document for that path, although its comment says that two documents for one file would overwrite each other.

It needs a slow disk and the same new name twice within seconds, but the loss is silent.

## Notes

- **N27** The ledger says that the core hears "at most about a second" after the file was replaced. The thread flushes the directory after the rename and before it answers. With a flush of 5 seconds I killed the core more than two seconds after the rename and got the "changed on disk" of that open point. The time is as long as that flush.
- **N28** `:trust off` on a slow disk, then `:qa`: NVide leaves without a word, and the project is still trusted at the next start. The message before said "trust is unchanged until the slow disk has written it", so this is not wrong, but nobody hears that the change was lost. Until it is stored, servers and Git writes go on. I recommend to stop them at once when trust is withdrawn, and to name a pending change when NVide is left.
- **N29** A `BufWritePost` handler that saves again is stopped after nine saves on a fast disk. On a slow disk it goes on without end: each late save starts the handler anew, and every start holds up an answer for two seconds. `:q` is refused all the time, and only `:qa!` leaves. Such a handler is wrong, but the limit for it does not work here.
- **N30** "the disk is slow and still writing X" stays in the status line beside "saved X", because no key cleared it. `UNPROTECTED` is removed in such a case.
- **N31** A mapping of `:w` and `:q!`, with a session file that is gone and cannot be created, took 4.0 seconds for one answer. That is still under five, but two waits of two seconds are the most that fits.

## What I tried and what held

- **Kill at each step** (creating, flushing, renaming, flushing the directory), with and without more typing after `:w`: the text came back each time, the file had the old or the new content, and a later `:w` worked, except for the conflict in the open point.
- **`:q!` while the save runs:** the text of `:w` comes back at the next start, also after `:w new.txt`, and also for a single file. What was typed after `:w` is gone, as the ADR says.
- **External change during the save:** `:w` is refused at the second check and the other content stays. `:w!` replaces it. A symbolic link stays a link, and the permissions stay.
- **Undo during the save:** after the save the text counts as changed, and `:q` asks.
- **`:wa` and autosave:** nothing counts as saved too early. What was typed during an autosave is saved by the next one.
- **Closing:** `:q` and closing the window are refused while a save runs and work after it. A handler that closes the file after a late save works.
- **Waits:** one `:w`, `:wa`, or `:trust`, and `:w` with `:trust` in one mapping, took 2.0 seconds. While a save runs the window looks once a second, and not at all when nothing is left.
- **Trust** counts only after the list is stored, for the project that the command was given in. When another project is open by then, its own trust is looked up. The second part is by reading.
- **Servers and the Git list** hear of the save when it is done. By reading.
- **N25** is fixed by reading: a count, `Ctrl-W`, and a begun mapping hold a late session back.

## Not checked

- A real busy disk, power loss, Windows, and macOS. CI for this commit was still running and is not counted.
- The window itself. What it shows is read from `crates/nvide-ui/src/lib.rs`.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| Change of ADR-0028 | **DISAGREE** | B14: its promise for `:q!` does not hold when the save fails. B15: it does not say what happens to two documents with one target |
| Code and tests | **DISAGREE** | B14, B15 |
| Ledger | **DISAGREE** | B14: the row "Disk that is slow or fails during `:w`" is not covered by its tests. Also N27 |

The design, with the check before the rename and the text that counts as unsaved until then, held in every kill. These verdicts count only for the reviewed commit.
