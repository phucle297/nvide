# Session file review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0029 and the change of ADR-0028) and phase lead (P2-E5), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `91dc32ec602919766f49c471d4e154db45153b9d`
- Review scope: the range `27ac533..91dc32e` as new code, ADR-0029, the change of ADR-0028, and P2-E5 at this commit. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **DISAGREE** for all three items, because of B9 and B10

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-sf-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory. They use the real core of this commit and, for the first format, the real core of `27ac533`. A preloaded library made creating, renaming, and removing session files slow, or made writes to them fail with "no space left".

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 67 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Reproductions in the copy | below |

## Blockers

### B9. The upgrade can delete unsaved text of the first format (ADR-0029, ADR-0028 migration, P2-E5)

`crates/nvide-core/src/session.rs`, `Store::read`: `last.flatten() < first` compares the first format with the newest numbered file, without looking whether that file has a snapshot. A file that was only just begun is newer than the session of the first format. Then the old session is not read, but it is put in `old`, and the next snapshot deletes it.

ADR-0029 says that a newer file without a whole snapshot is ignored, and that the first format is read and then replaced.

Reproduced in three ways. In each the old core held answered text that was not saved:

| Steps | Next start |
| --- | --- |
| Start the new core with a full disk. It restores `precious!` and says that changes are not protected. It leaves an empty `.1`. End it, and free the disk | Empty document and no message. The old session and its log are deleted |
| Start the new core on a disk that takes 4 seconds to create `.1`. Kill it when the file is there but the snapshot is not | The same |
| New core with the text `one!`, then the old core with `two!`, then the new core with a full disk | `one!` comes back, which is the older text. `two!` is deleted |

The old core answered those edits, so this is a loss of acknowledged edits. The newest file with a whole snapshot has to be compared, and the first format may be removed only after it was read or is known to be older than that.

### B10. When the lock file is late, the editor runs without a session until it ends (ADR-0028, ADR-0029, P2-E5)

`Store::open` returns "the disk is busy" when the directory and the lock file are not there within two seconds. `start_session` in `workspace.rs` has already taken `self.sessions`, so nothing tries again.

ADR-0028 now says: "When there is no session file yet, the core waits for it at most two seconds. After that the status line says that changes are not protected, and the core tries again each second." That is true for the session file, but not for the lock file, which is created before it on the same disk.

Reproduced: the first start in a project while creating a file takes 8 seconds. The status line says "no session: the disk is busy". The disk was normal again right after that. I typed text, waited 9 seconds with views, and typed more. All of it was answered, no message was shown any more, and no session file was made. After a kill the next start showed an empty document.

One slow creation at the start therefore removes the protection for the whole run, and the message goes away with the first key. Before this change the same start took too long, and the UI started a new core that could get its session.

`a_busy_disk_is_reported_at_the_start_and_does_not_stop_typing` does not see this, because its lock file exists already and only the session file is slow.

## What I tried and what held

- **Creation, renaming, and removal take 8 seconds**, with a session file that must be replaced: over 14 rounds of large pastes, undo, typing, and views, the slowest round of keys took 17 ms. After a kill all answered text came back once the disk was normal. My earlier test timed out here.
- **`:q!` on that disk** took 2.0 seconds. The old text stayed in the file and was not restored, as ADR-0028 says.
- **A kill while a file is replaced:** the new test in `lifecycle.rs` passed. I read each step: the old file gets the edits until the new one has a whole snapshot, and is removed after that.
- **Full disk during a run:** every answer says that changes are not protected. The first key after space is free makes a new file, and the text survives a kill. The empty files are removed.
- **A session directory that is removed** is noticed at the next snapshot and reported.
- **Downgrade and upgrade** without an interruption: the last session is used.
- **Numbers and late threads:** a number is not used twice in one core. A killed core keeps the lock until a call in the system has ended, so a late creation or removal cannot meet the next editor. After a normal end the lock is free shortly before the process ends. I found no order of real calls that loses text there, but this is from reading, not from a test.
- **Flush and typing at the same time**, 15 times with 3 MB on ext4 without other load: adding took 7 ms at most and mostly under 0.3 ms.

## Notes

- **N16** A damaged file is renamed or copied on the request thread at the start (`Store::keep`). With a rename of 8 seconds the first request timed out after 5. ADR-0029 says that the core waits at most two seconds for a rename at the start. No text is lost, because the file is only renamed.
- **N17** "Only at the start and the end", in ADR-0029 and the ledger, is not exact. After a failed write, or when the session file is gone, `write` waits up to two seconds in the middle of a run too. From the code. ADR-0028 describes this case better.
- **N18** When the next file can never be created but the current one works, nobody is told, and the file grows by a snapshot each time. From the code.
- **N19** The ledger lists `:w` and the trust list as places that can still wait for the disk. N16 belongs there too, unless it is fixed.

## Not checked

- A real busy disk, because I was asked not to load it. The slow calls were simulated before they reach the system. My library also slows the opening of a lock file that exists, which a real disk may do quickly, so I do not count the restart with an existing lock file as part of B10.
- Power loss, Windows, and macOS. CI for this commit was still running and is not counted.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| ADR-0029 | **DISAGREE** | B9, B10 |
| Change of ADR-0028 | **DISAGREE** | B10, and B9 for its migration |
| P2-E5 | **DISAGREE** | B9, B10 |

The design itself, one file that is only added to, did what it promises in every test of a running session. These verdicts count only for the reviewed commit.
