# Session file second review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0029 and the change of ADR-0028) and phase lead (P2-E5), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `9e9ec4adc138d7a0f2e6e2a1284e10bf6d48a926`
- Review scope: the range `91dc32e..9e9ec4a` as new code, the findings of [the first review](91dc32e-session-file-lead.md), and ADR-0029, the change of ADR-0028, and P2-E5 at this commit. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **AGREE** for ADR-0029. **DISAGREE** for the change of ADR-0028 and P2-E5, because of B11

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-sf2-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory. They use the real core and hosts of this commit and, for the first format, the real core of `27ac533`. A preloaded library made calls on session files slow or made them fail. The language server was a small stub that marks and renames the word `bad`.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 72 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Reproductions in the copy | below |

## Earlier findings

| Finding | State | What I ran |
| --- | --- | --- |
| B9 the upgrade deletes unsaved text | Fixed | The same three cases: a full disk, a kill after the file was created, and a downgrade before a full disk. The last text came back each time, was protected again, and the old files were removed after that |
| B10 a late lock file leaves the run without a session | Fixed | The same first start with 8 seconds for each creation. The message stayed until the session was there. The text typed meanwhile and after that survived a kill |
| N16 | Fixed by reading | Opening, reading, and keeping damaged files are on the other thread now |
| N17, N18, N19 | Fixed | The texts say it |

## Blocker

### B11. A session that comes late leaves the language servers and the colors with the wrong text (ADR-0028, P2-E5)

`crates/nvide-core/src/workspace.rs`, `take_session` and `restore`. `restore` was written for an empty workspace. Now it can also replace documents that are open. The numbers of documents are given in the same order in each run, so the restored document often has the number, the path, and the buffer version of the one that it replaces.

- `Servers::sync` sees the same number and path and no edits, and sends nothing. The server keeps the text of the file, and later edits go to that wrong text.
- `Highlighter::request` sees the same number and version and does not parse again.

Reproduced in a trusted project. `a.rs` holds the first text. In the first run I swapped its lines without saving, and killed the core:

```text
file:                    unsaved text:
let bad = 1;             //  text = 2;
//  text = 2;            let bad = 1;
```

| | Session in time | Session after 4 seconds, `a.rs` opened meanwhile and not changed |
| --- | --- | --- |
| Restored text | right | right |
| Error mark | on `bad` | on `text`, in the comment |
| Colors | right | the comment has the colors of code, and the code those of a comment |
| `:rename WRONG` | `let WRONG = 1;` | `//  WRONGt = 2;`, reported as "1 changes" |

The rename changed the wrong place in the recovered text. The check "is not what the server saw" compares only the version and the length. With another length the rename is refused, but the wrong mark stayed after another edit too. This breaks the rule of ADR-0031 that edits and problems belong to the version they name.

It needs a slow start, an open file with unsaved text in the session, and a trusted project. That is the case the late restore was made for. Restored documents must not look like the ones before them, for example with numbers that were never used, or the servers and the colors must forget the old ones first.

`a_session_that_opens_late_protects_the_text_and_replaces_none` checks the text only.

## Notes

- **N20** A late restore also takes the focus. I opened the terminal and typed `echo` while the session was opening. The session arrived with the next key, and `dd`, which was meant for the terminal, deleted a line in the restored document. The same follows from the code for somebody who pressed `i` but has typed nothing yet. Undo brings the line back, but a restore should not send the keys of the user to another place. I recommend to fix this together with B11.
- **N21** Files that were opened meanwhile and not changed lose their tabs, and the message does not say so. Nothing is lost on the disk.
- **N22** When text was saved while the session was late, the older unsaved text comes back on the screen with "changed on disk". `:w` refuses, and the saved file stays as it is. This follows the ADR.
- **N23** "is kept as" is reported before the file has that name. After a kill following the renaming, the next start shows an empty document and does not mention the kept file. Its text is there, and it was named on the screen in the run before.

## What I tried and what held

- **Late session beside new text:** the text on the screen stays, and the old session is kept. A kill after the renaming and before the new file leaves the kept file. By reading, a kill before the renaming leaves the old session as it was.
- **An end while the session is still opening:** `:q!` and a window that disappears end at once. The old session is unchanged and comes back later.
- **`:q!` with removals of 8 seconds:** 2.0 seconds, and discarded text does not come back.
- **Removals that fail:** the files stay in order and the newest one has the text. When removing works again, the next replacement removes all of them.
- **Removals that hang:** by reading, each one waits for the one before it, so the order stays. The files and one thread for each replacement stay until the disk goes on.
- **Waits:** the first request and the end took 2.0 seconds at most in all runs, and requests while the session was opening a few milliseconds.

ADR-0029 says what the code does.

## Not checked

- A real busy disk, power loss, Windows, and macOS. The Windows change is only read: the file is opened for writing and goes on at its end. CI for this commit was still running and is not counted.
- Which files a real language server would change in the case of B11. The stub shows what the core sends and accepts.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| ADR-0029 | **AGREE** | B9 and B10 are fixed. B11 is not about the file or the log |
| Change of ADR-0028 | **DISAGREE** | B11: the late restore |
| P2-E5 | **DISAGREE** | B11 |

These verdicts count only for the reviewed commit.
