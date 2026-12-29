# Session file second review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `9e9ec4adc138d7a0f2e6e2a1284e10bf6d48a926`
- Range since the last review: `91dc32e..9e9ec4a`
- Overall result: **AGREE on all three items.** No blocker is open. The notes below remain.

The reviewer did not author or implement the change and fills no other slot. The scope is ADR-0029, the changed lines of ADR-0028, and P2-E5 with its code, tests, and ledger rows. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory on a real disk, with its own target directory.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core` | pass, navigation ignored as designed |
| All unit tests of `nvide-core` 9 times, and 4 times on two CPUs | all passed |
| The new and the timed session tests 2 or 3 times each on one CPU shared with 3 busy loops | all passed |
| B1 with a real core: `:q!`, and `:w` then `:q`, 2 times each | no wrong text came back in 4 runs, no session file was left |
| The same with every flush 1.5 s longer | no wrong text in 4 runs; the end took 2.0 s and left only the file without discarded text |

Each change was made alone, and all unit tests of `nvide-core` were run.

| Change | Result |
| --- | --- |
| A removal does not wait for the one before; it forgets what that left | each caught |
| The end does not add a snapshot without discarded text first; the end does not wait | each caught |
| Half a record is not cut off; writing goes on at the start of the file | each caught |
| The first format always wins, or never | each caught |
| A begun file hides a session of the first format | caught |
| A record that failed is followed by others | caught |
| A kept session does not end in a short file | caught |
| A new wait for each key; no limit for the wait at the start | each caught |
| No retry without a key; timed snapshots go on while the disk creates nothing | each caught |
| A late session always replaces the text, or never comes back | each caught |
| A late session is not looked for, not reported, or not set aside | each caught |
| Files are removed from the newest to the oldest | **not caught** (N1) |
| Removal goes on after a file could not be removed | **not caught** (N1) |
| Removal goes on after the flush failed; no flush at all | **not caught** (N1) |
| The end waits longer than two seconds for a removal | **not caught** (N1) |
| The first file gets two seconds of its own | **not caught** (N1) |

## Earlier blockers

| Blocker | State | Basis |
| --- | --- | --- |
| B1, discarded text comes back | Closed | A removal waits for the one before, takes over what that left, and stops at the first file that stays. The current file goes last. Shown with the real core, also with a slow flush |
| B2, no cut on Windows | Closed by reading | The file is opened with `write(true)`, which gives the right that `set_len` needs, and `seek` moves to the end. Not run on Windows; the test that cuts a file runs there in CI |

The two fixes for the other reviewer hold as well: a session of the first format is removed only after a new snapshot, and a session that opens late is taken or set aside.

Of the earlier notes, N1 is done except for the flush, and N2 to N6 are done.

## Findings

No blocker.

- **N1.** Five changes in the table have no test that fails. The first two belong to the fix of B1: when file N-1 cannot be removed, for example because another program holds it on Windows, file N must stay. `discarded_text_does_not_come_back_…` covers a late removal and a removal that is taken over, but no file that stays. The code is right in all five as far as reading shows.
- **N2.** A session that opens late can take keys that were meant for something else. `start_session` runs before the key of the same request (`crates/nvide-core/src/workspace.rs:241`), and a restored tab starts in normal mode. Shown with a lock file that came late: the user pressed `i`, the session came, and the next text `dd` deleted a line of the restored unsaved text. The message about the restored text was not visible after that key. Undo brings the line back. It would be safer to take a late session only in a request without a key, or to drop that key.
- **N3.** The same late session replaces files that were opened meanwhile without a word. In a trial with `:e b.txt`, the tab was gone after the next key. Nothing unsaved is lost, and ADR-0028 allows it, but the text should say so.
- **N4.** Three tests fail when the disk takes more than two seconds to flush or remove a file, because they expect that a normal end leaves nothing: `a_single_file_keeps_a_session_only_after_a_crash`, `discarded_text_does_not_come_back_…`, and `a_long_file_…`. This was shown with a removal that takes 2.1 s. The first two also failed once each in this review in runs whose change does not concern them, while the disk was busy. The code is right then, but CI can fail for that reason. `any_keys_leave_a_view_that_fits_and_text_that_undoes` failed once in the same way. Its message was not kept, and it did not fail in the 13 whole runs without a change, or again with that change. A start that took more than two seconds would explain it, but that is not proven.
- **N5.** When the first format is used although a newer file of the second format was damaged, the report about that file is lost (`damaged` is replaced in `Store::read`). The damaged file is still kept.

## Documents

The changed texts of ADR-0028 and ADR-0029 say what the code does: the limits at the start, at the end, and after a failed file; the order of removal; the late session; damage in an old part; and the rule for the first format. The ledger names the new tests in the right rows, says on which systems they run, and marks the main row of P2-E5 as pending.

## Not checked

- CI for this commit, which was still running. The network was not used.
- Windows, macOS, and the display. The tests with a pipe do not run on Windows, and the one for a late session runs only on Linux.
- `cargo fmt`, Clippy, and MSRV, which cannot run offline with the toolchain here.
- Power loss, a full disk, and heavy disk load.
- The full workspace run. Only `nvide-core` was tested.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| ADR-0029 | **AGREE** | Answered edits are kept at each step, and the text matches the code |
| ADR-0028, the change only | **AGREE** | B1 closed; the late session does what the text says, see N2 and N3 |
| P2-E5 | **AGREE** | B1 closed, B2 closed by reading. A green CI run is needed, on Windows above all |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
