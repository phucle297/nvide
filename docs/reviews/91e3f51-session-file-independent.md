# Session file fourth review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `91e3f5161617ce00616191c203e20601fb9f6b9c`
- Range since the last review: `3861f45..91e3f51`
- Overall result: **AGREE on all three items.** No blocker is open. The notes below remain.

The reviewer did not author or implement the change and fills no other slot. The scope is ADR-0029, the changed lines of ADR-0028, and P2-E5 with its code, tests, and ledger rows. What did not change keeps the basis of [`3861f45-session-file-independent.md`](3861f45-session-file-independent.md). ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

The last review missed the first blocker of the other reviewer: its trial asked for a view without looking at `refreshMs`, so it did not see that a window would never ask. The new tests ask only when the answer says so.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory with its own target directory.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core` | pass, navigation ignored as designed |
| Both tests for a late session, `a_busy_disk_…`, and `timed_snapshots_…` 3 times each on one CPU shared with 3 busy loops | all passed, 3 to 11 s each |

Each change was made alone, and all unit tests of `nvide-core` were run.

| Change | Result |
| --- | --- |
| The wait is computed before `protect`, as it was | caught by `a_session_that_opens_late_is_taken_when_nobody_types` |
| A session that is still opening does not ask for another look | caught by both tests |
| The session is not received after the keys | caught by `a_late_session_mixes_with_no_other_text` |
| A key takes the session although nothing is unsaved | caught by both tests |
| Typing, or insert mode alone, does not hold the session back | each caught |
| A view does not take the session | the test did not end in 55 s; its loop gives up after about 100 s |
| The outdated message stays; the terminal loses the keys; old document numbers; no message about replaced files | each caught |
| A late session replaces unsaved text | caught |
| A begun command, or the palette, does not hold the session back | **not caught** (N2) |
| A session is received after the end | **not caught** (N2) |

The trial with keys was repeated: a key, then the session comes, then the view that the window asks for.

| Key | Session taken by that view |
| --- | --- |
| `i`, `v`, `:`, `/`, `d`, `y`, `g` | no |
| `i`, then `dd` in the next request | the text on the screen becomes `dd`, and the session is set aside and reported |
| `3` (a count), `Ctrl-W` | yes (N1) |

## `work_when_due` and `next_work`

The split changes only when the rest of the wait is computed. The same three times are used: autosave, the session, and the check of an unconfirmed save. They are now read after `protect`, so a wait that `protect` starts counts in the same answer. That was the missing look. A time that passes between the two calls gives zero, which `answer` rounds up to 1 ms, so the window still asks again. After the end both do nothing, as before.

## Findings

No blocker.

- **N1.** ADR-0028 says that a late session comes only when "nobody is in the middle of typing, so no key hits a text it was not meant for". That is more than the code does. `is_mid_command` knows an operator and `g`, but no count, and the check does not look at `choosing_window`, which `Ctrl-W` sets, or at the begun keys of a mapping. After `3` or `Ctrl-W` the session was taken. A key that is pressed just when the view changes also meets the new text. The effect is small, but the text should say "a command that was begun" with its limits, or the check should cover these.
- **N2.** No test covers a begun command, the palette, or the end in `receive_late_session`. The first was seen to work in the trial (`d`, `g`, `y`). The other two are right as far as reading shows. The damage report of the first format still has no test, as the coordinator said.
- **N3.** While somebody stays in insert mode without typing, a session that is ready is not taken, and the status line goes on to say "the disk is busy". The first letter then sets the session aside as "came too late". This follows the rule in the ADR, but the reason that is shown is wrong at that time.
- **N4.** The tests that need more time on a very slow disk (N3 of the last review) are unchanged.

## Documents

Apart from N1 the changed text of ADR-0028 matches the code, and a request that opens a path no longer takes a late session, so that gap of the last review is closed. ADR-0029 did not change. The ledger names both new tests and says that they run on Linux.

## Not checked

- CI for this commit, which was still running. The network was not used.
- Windows, macOS, and the display. The tests for a late session run only on Linux.
- `cargo fmt`, Clippy, and MSRV, which cannot run offline with the toolchain here.
- Power loss, a full disk, and heavy disk load.
- The full workspace run. Only `nvide-core` was tested. `session.rs` did not change, so its breaks were not repeated.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| ADR-0029 | **AGREE** | Unchanged, and so is the session file |
| ADR-0028, the change only | **AGREE** | A late session is taken without a key and reported; wording in N1 |
| P2-E5 | **AGREE** | The recovery now also reaches a user who presses nothing. A green CI run is needed, on Windows above all |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
