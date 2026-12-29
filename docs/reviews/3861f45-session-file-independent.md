# Session file third review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `3861f450ee5646c46ad9deb3faadc7f7a567bf0a`
- Range since the last review: `9e9ec4a..3861f45`
- Overall result: **AGREE on all three items.** No blocker is open. The notes below remain.

The reviewer did not author or implement the change and fills no other slot. The scope is ADR-0029, the changed lines of ADR-0028, and P2-E5 with its code, tests, and ledger rows. What did not change keeps the basis of [`9e9ec4a-session-file-independent.md`](9e9ec4a-session-file-independent.md). ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory with its own target directory.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core` | pass, navigation ignored as designed |
| `a_session_that_opens_late_…`, `discarded_text_…`, `a_single_file_…`, `a_long_file_…`, `timed_snapshots_…` 3 times each on one CPU shared with 3 busy loops | all passed |

Each change was made alone, and all unit tests of `nvide-core` were run.

| Change | Result |
| --- | --- |
| Files are removed from the newest to the oldest; removal goes on after a file that stays | each caught by `discarded_text_…`, by the new part with a refused removal |
| A removal does not wait for the one before; it forgets what that left; no snapshot without discarded text at the end | each caught |
| The end does not remove the file; the end does not wait | each caught |
| A key takes a late session | caught by `a_session_that_opens_late_…` |
| Restored documents keep their old numbers | caught by the same test, through the colors |
| The message about replaced files is missing | caught by the same test |
| The report about a damaged newer file is lost | **not caught** (N1) |
| The terminal loses the keys when a late session comes | **not caught** (N1) |
| A key does not set a late session aside when there is unsaved text | **not caught**; the next view does the same, so only the delay differs |

## Earlier findings

| Finding | State | Basis |
| --- | --- | --- |
| N1, order and stop of the removal | Closed | See the table. The flush and the two time limits stay untested, which is acceptable |
| N2, a late session takes a key | Closed for the case that was shown | The trial was repeated. After `i`, a session that is ready, and `dd` in the next request, the text `dd` went into the text on the screen, and the session was set aside. See N2 below for the rest |
| N3, files are replaced without a word | Closed | A message and the ADR say it |
| N4, tests that need a fast disk | Closed for a normal end | See N3 below |
| N5, a lost damage report | Closed by reading | `damaged_log.or(damaged)` in `Store::read` |
| Other reviewer: numbers of restored documents | Closed | Each document gets a number from `new_id`, and the tabs are mapped to it. The log cannot mix old and new numbers, because a restored session is written as a snapshot before any edit is added |

## Findings

No blocker.

- **N1.** Two of the new fixes have no test: the damage report (`crates/nvide-core/src/session.rs:206`) and the focus of the terminal (`crates/nvide-core/src/workspace.rs:1056`). Both are right as far as reading shows.
- **N2.** After a pause a late session still changes what the next keys mean. Shown: `i`, then the view that the window asks for by itself, then `dd`. The restored text was on the screen in normal mode, and `dd` deleted a line of it. The same happens to a command line or a palette that was begun. ADR-0028 describes the rule, the screen shows the new text before the key, and a window asks only when no key came for a while. So this is accepted, but whoever types without looking can hit it.
- **N3.** `a_long_file_…`, `a_session_of_the_first_format_…`, and `a_file_that_was_just_begun_…` give all removals together five seconds (`only` in `session.rs`). With 2.1 s for each removal they failed. That is a much slower disk than the tests met here.
- **N4.** After a late session was taken and stored, the status line still says "changes are not protected: the disk is busy" until the next key, also beside "unsaved text restored". That is no longer true then.

## Documents

The changed text of ADR-0028 says what the code does. One small gap: a session is also taken in a request that opens a path, not only when the window asks for a view. ADR-0029 did not change and still fits. The new open point in the ledger, about a session that is named before its file has that name, is correct: the rename happens on the thread that creates the next file.

## Not checked

- CI for this commit, which was still running. The network was not used.
- Windows, macOS, and the display. The test for a late session runs only on Linux.
- `cargo fmt`, Clippy, and MSRV, which cannot run offline with the toolchain here.
- Power loss, a full disk, and heavy disk load.
- The full workspace run. Only `nvide-core` was tested. B1 was not repeated with the real core, because the code of the removal did not change.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| ADR-0029 | **AGREE** | Unchanged, and the code still keeps every answered edit |
| ADR-0028, the change only | **AGREE** | The text about a late session matches the code |
| P2-E5 | **AGREE** | The order of removal is tested now. A green CI run is needed, on Windows above all |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
