# Session file fourth review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0029 and the change of ADR-0028) and phase lead (P2-E5), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `91e3f5161617ce00616191c203e20601fb9f6b9c`
- Review scope: the range `3861f45..91e3f51` as new code, the findings of [the third review](3861f45-session-file-lead.md), and ADR-0029, the change of ADR-0028, and P2-E5 at this commit. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **AGREE** for all three items

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-sf2-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory, with the real core and hosts and a stub language server. A preloaded library let the lock file take 4 seconds, or made opening it fail after that. The client asked for a view only when the last answer had a `refresh_ms`, and after that time, as the window does.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 73 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Reproductions in the copy | below |

## Earlier findings

| Finding | State | What I ran |
| --- | --- | --- |
| B12 without a key the late session is never taken | Fixed | The same file and directory, 8 seconds without a key. The first answer says `refresh_ms` 1000, and `precious` came back after two views |
| B13 the report of a late session is wiped | Fixed | A letter every 100 ms. The answer to the key that takes the session names the `*.kept-<seconds>` file. A lock file that fails is reported as "no session: Input/output error", and another editor as "open in another NVide; this one keeps no session" |
| N24 the session comes in insert mode | Fixed | With `i`, `:`, or `/` pressed and nothing more, the session waited while the client looked each second, and it came after Escape |
| B11 | Still fixed | The same swapped lines, mark, and rename |

## The range as new code

- **Waits:** after the work was done, a clean, a typed, and an undone text each asked for one more view and then for none. Autosave wrote the file at its time with three views in four seconds. The Git list and a server asked every 50 ms while they were busy, and I saw no shorter wait. I found no busy loop, and no state in which nobody looks again while the session is opening.
- **Close:** a window that is closed with unsaved text while the session is ready gets both reports, about the unsaved text and the kept file. A close without unsaved text takes nothing, and the old session stays as it is. The second is by reading.
- **Terminal keys and `open`** use the same place in `answer`, after the message was cleared. By reading.
- **The message that is removed:** only the part about protection goes, and only after a snapshot was written. Other parts stay, which I saw in the late restores.
- **A text that is saved while the session is late** leads to the restore of the older session, as in the second review.

## Notes

- **N25** ADR-0028 says that the session comes when "nobody is in the middle of typing, so no key hits a text it was not meant for". That is too strong. `Editor::is_mid_command` knows operators and `g`, but not a count: I pressed `2`, and the session came before the next key. By reading, the same is true for a started mapping (`held`) and for `Ctrl-W`. The keys after it then go to the restored text. Undo brings it back, and it needs a pause in the middle of a command just when a slow session arrives.
- **N26** The report of a kept file, of a failed lock, or of another editor stays until the next key. Somebody who types on sees it only for a moment, and the last two mean that the whole run is not protected. An ordinary start without a session reports it in the same way, so this is not new. The comment at `UNPROTECTED` says "as long as edits are not in the session", which is not true for these two.

## Not checked

- A real busy disk, power loss, Windows, and macOS. CI for this commit was still running and is not counted.
- The window itself. The rule for its next view is read from `crates/nvide-ui/src/lib.rs`.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| ADR-0029 | **AGREE** | B13 is fixed; N26 |
| Change of ADR-0028 | **AGREE** | B12 and B13 are fixed; N25 |
| P2-E5 | **AGREE** | B12 and B13 are fixed. Its CI run for this commit is still needed in the ledger |

These verdicts count only for the reviewed commit.
