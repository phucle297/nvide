# Session file third review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0029 and the change of ADR-0028) and phase lead (P2-E5), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `3861f450ee5646c46ad9deb3faadc7f7a567bf0a`
- Review scope: the range `9e9ec4a..3861f45` as new code, the findings of [the second review](9e9ec4a-session-file-lead.md), and ADR-0029, the change of ADR-0028, and P2-E5 at this commit. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **DISAGREE** for all three items, because of B12 and B13

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-sf-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory, with the real core and hosts and a stub language server. A preloaded library let the lock file take 4 seconds, or made opening it fail after that.

This time the test client asked for a view only as the window does: when the last answer had a `refresh_ms`, and after that time. My clients before asked all the time.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 72 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Reproductions in the copy | below |

## Earlier findings

| Finding | State | What I ran |
| --- | --- | --- |
| B11 servers and colors keep the wrong text | Fixed | The same swapped lines and the late session. The mark is on `bad`, `:rename WRONG` gives `let WRONG = 1;`, and a later edit gets its mark in the right place. The result is the same as with a session in time |
| N20 a late restore takes the focus | Fixed for the terminal | `echo dd` went to the terminal, and the document did not change. See N24 |
| N21, N23 | Fixed | The status line and the ledger say it |

## Blockers

### B12. Without a key the late session is never taken (ADR-0028, P2-E5)

`Workspace::answer` in `crates/nvide-core/src/workspace.rs` asks `work_when_due` for the next time before `protect` notes that the session is still opening. So the first answer says `refresh_ms` 0, and the window does not ask again. The heartbeat asks for no view.

ADR-0028 says that "the core looks again each second" and that a late session is restored when there is no unsaved text.

Reproduced with a file and with a directory. The session held `precious`, and the lock file came after 4 seconds:

1. The first answer said "changes are not protected: the disk is busy" with `refresh_ms` 0.
2. For 8 seconds no view was asked, and the screen stayed empty.
3. In the file, I then typed `ix`. That made the text unsaved, so the next view set the session with `precious` aside.

Somebody who waits for the text never gets it, and the first letter they type puts it away. In the directory, a key that changed nothing started the views, and the session came a second later.

`start_late` in the tests presses keys before it looks at `refresh_ms`, so it does not see this. The order was the same in `9e9ec4a`; I missed it because my client asked for views without being told to.

### B13. What a late session reports is wiped by the key that takes it (ADR-0028, ADR-0029, P2-E5)

With unsaved text `Workspace::key` calls `start_session`, which reports, and then `press_all` clears the message before each key. The terminal path clears it too. While somebody types without a pause of a second, the key and not a view takes the session.

Reproduced by typing a letter every 100 ms and collecting the message of every answer:

- **A session that is set aside:** the file `*.kept-<seconds>` was there, but no answer named it. ADR-0028 says it is reported. The old unsaved text is gone from the screen and from the next start, and nobody is told that it exists.
- **A lock file that fails with an error after 4 seconds:** "changes are not protected: the disk is busy" went away, and nothing took its place. The run then had no session, and all later edits were answered without protection and without a word. ADR-0029 says that the status line tells this.

By reading, "open in another NVide; this one keeps no session" and the report of a damaged session are lost in the same way.

This was so in `9e9ec4a` too, and I missed it. The reports have to be made after the keys were handled, or outlive them.

## Notes

- **N24** Somebody who pressed `i` and has typed nothing yet gets the restored document in normal mode. The next letters are then commands. Undo brings the text back. By reading.

## What I looked for and did not find

- **Old document numbers elsewhere:** the lists of places and of Git changes use paths. A question to the servers is dropped because the version changes, and its document is closed before the new one is opened under the same path. Suggestions are only shown in insert mode, which a restore ends. Undo belongs to the document. All by reading.
- **Window numbers** still come from the session. They are kept only in the layout, which is replaced as a whole.
- **Two damaged files at an upgrade:** the report of the second format is kept when the log of the first one is fine. By reading.
- **Unprotected text:** text typed while the session is late is protected at the next key or within about a second after it, when the session can be opened.

## Not checked

- A real busy disk, power loss, Windows, and macOS. CI for this commit was still running and is not counted.
- The window itself. The rule for its next view is read from `crates/nvide-ui/src/lib.rs`.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| ADR-0029 | **DISAGREE** | B13: unprotected edits without a message. The file and the log are fine |
| Change of ADR-0028 | **DISAGREE** | B12, B13 |
| P2-E5 | **DISAGREE** | B12, B13 |

These verdicts count only for the reviewed commit.
