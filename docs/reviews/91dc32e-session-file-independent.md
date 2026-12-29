# Session file review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `91dc32ec602919766f49c471d4e154db45153b9d`
- Range: `27ac533..91dc32e`
- Overall result: **DISAGREE on all three items, because of B1 and B2.**

The reviewer did not author or implement the change and fills no other slot. The scope is the session in one file: ADR-0029, the changed lines of ADR-0028, the code and tests, and the ledger rows for P2-E5. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory on a real disk, with its own target directory.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core` | pass, navigation ignored as designed |
| `a_long_file_…`, `a_disk_that_…`, `a_busy_disk_…` 3 times each on one CPU shared with 3 busy loops | all passed |
| `no_answered_text_is_lost_while_the_session_file_is_replaced` 2 times under the same load | passed, 5 s each |
| `a_session_of_the_first_format_…` 60 times idle, 40 times under load; all session tests 12 times | all passed, but see N2 |

Each change was made alone, and the related tests were run.

| Change | Result |
| --- | --- |
| The old file is removed before the new one has a snapshot | caught by the new kill test and in `session.rs` |
| A number is used twice | caught |
| An incomplete last record is not cut off | caught in `session.rs` |
| A begun newer file hides the older one | caught by the kill test and in `session.rs` |
| Damage is not reported, in three places | each caught |
| No limit for the wait at the start, or at the end | each caught |
| A new wait for each key; a wait although a file is open | each caught |
| The file is never replaced; old files are never removed | each caught |
| A file that someone removed goes unnoticed | caught in `workspace.rs` |
| The first format is used only when no other file is there | caught |
| A normal end does not remove the file of a single-file session | caught |
| No flush before the removal | **not caught** (N1) |
| The first format is always used, also when it is older | **not caught** (N1) |
| No retry without a key | **not caught** (N1) |
| Timed snapshots go on while the disk creates nothing | **not caught** (N1) |
| The end of a kept session does not start a short file | **not caught** (N1) |
| The end of a single-file session does not first add a snapshot without unsaved text | **not caught** (N1) |
| Something follows a record that was written only in part | **not caught** (N1) |

## Findings

### B1, BLOCKER: a normal end can bring back discarded text

`Store::finish` (`crates/nvide-core/src/session.rs`) removes the current file of a single-file session with one thread, while an earlier thread may still flush that file before it removes the one before it. `finish` waits only for the last thread, because `remove_old` overwrites `removed`. The last thread does not flush, since `file` is `None`, so it is done first. The process ends, file N is gone, and file N-1 stays. It holds the unsaved text, and nothing newer hides it.

`finish` starts both threads itself when the next file is ready at that moment: its `write` moves to file N and starts the first removal, and the lines after it remove N.

This was shown without any change to the code and without load on the disk:

- A store whose next file is ready is ended with `finish(.., false)`. File 1 with 5 MB of old text was left in 20 of 20 runs.
- The real core opens a file of 300 KB, inserts text, and gets a cursor key and a pause of one second seven times. Then comes `:q!`, and the core is stopped when the view says `exit`, as the UI does (`crates/nvide-ui/src/lib.rs`, `Drop` of the supervisor). At the next start the discarded text was back with "unsaved text restored" in 4 of 4 runs.
- When the core lived 100 ms longer, it did not come back in 3 runs. With a flush that takes 500 ms longer it came back in 3 of 3. ADR-0029 names 0.2 to 1.4 seconds for a flush.

The same order follows from the code for `:w` and then `:q` during a flush. File N-1 then ends with text from before the save, so the next start would show old text as a conflict, and `:w!` would replace the saved file with it. This case was not run with the real core; a store test left file 1 in the same way.

An error has the same effect: when the earlier flush or removal fails, its result is dropped, the file is not in `old` any more, and `finish` still removes N.

ADR-0028 says that a normal exit removes a single-file session, that `:q!` leaves no discarded text, and that with a busy disk the old text "is not restored". Two of these do not hold on an idle disk either. No answered edit is lost, but the recovery gives back wrong text, so P2-E5 is affected too. The file with the snapshot without unsaved text must go last, after all earlier removals succeeded, and must stay when they did not. A test needs a slow or failed earlier removal.

### B2, BLOCKER: on Windows a session file cannot be cut after a restart

`Store::read` opens the file with `append(true)` only (`crates/nvide-core/src/session.rs`, before `set_len`). On Windows the standard library then asks for `FILE_GENERIC_WRITE` without `FILE_WRITE_DATA`. Changing the end of a file needs `FILE_WRITE_DATA`, so `set_len` is refused.

- After a kill during a write, the file ends with half a record. `set_len` fails, `read` returns the error, and the core says "no session: …". The answered edits are in the file but are not restored.
- `FlushFileBuffers` may be refused for such a handle too. The removal thread would then fail and leave the old files. This is less certain.

This was not run on Windows. It follows from `get_access_mode` in the Windows part of the Rust 1.82 standard library. The reviewer did not find it alone: while the reviewer listed processes to look for leftovers of the load test, a command of the coordinator was visible that fixes exactly this on a later branch. The code at this commit was then checked against it. On Linux the same code works, so no local test shows it.

### Notes

- **N1.** Seven changes in the table have no test that fails. The code is right in all seven as far as reading shows. Two matter most:
  - *Older first format.* When the core is killed after the new file was written and before the old one is gone, the next start must take the newer one. If this broke, answered edits would be lost. The test only covers a newer first format.
  - *Retry without a key.* `a_busy_disk_is_reported_at_the_start_and_does_not_stop_typing` says that it checks this, but the last key set the timer, and the disk goes on before it runs out. With three seconds of polls before the pipe is opened, the test fails without the retry and passes with it.

  "A normal end leaves one short file" in `a_long_file_…` also passes for another reason: the file is already short. The missing flush cannot be tested without a power loss.
- **N2.** `a_session_of_the_first_format_is_read_and_replaced` can fail for no reason. `only` returns when the first snapshot file is gone, and the next line (`session.rs:1244`) expects that the log is gone too, which the thread removes after it. This failed once here, in a run whose code change does not concern it. A slow machine makes it more likely.
- **N3.** ADR-0029 says that the core waits at most two seconds at the start. `Store::open` waits up to two for the lock, and `write` gets two more when files are there but none can be used. `read` also renames, copies, and cuts files on the main thread without any limit; it does so only for damage or half a record. The text should say this.
- **N4.** Damage in an early record makes all later ones unused, also a whole snapshot after it. With one changed byte in the first of two snapshots, nothing was restored, although the second one was good. ADR-0029 says "the records before it are used", and the file is kept, so this is no violation. But old snapshots now stay in the file, so damage in bytes that nobody needs costs the session.
- **N5.** "A file with a whole snapshot exists at every moment, also after a power loss" does not hold for the first file of a project. Nothing flushes it, because no old file is there to be removed.
- **N6.** The ledger row for `P2-R7` and `P2-E5` names the new test `a_file_gives_back_…` beside commit `c7c997b`, an old CI run, and AGREE for `d73a565`. The paragraph above the table says that these rows need a new review and run, but the row itself says the opposite. The row "Core killed while the session file is replaced" and the one about a busy disk are correct, except for the retry in N1.

## What holds

- The order of a replacement is right for a kill at any point: the old file is used until the new one has a whole snapshot.
- Edits are added before the answer, and an edit never waits for a new file.
- Open points in the ledger about `:w`, the list of trusted projects, and a full write cache are honest.

## Not checked

- CI for this commit, which was still running. The network was not used.
- Windows (see B2 for what that means), macOS, and the display. The tests for a busy disk do not run on Windows.
- `cargo fmt`, Clippy, and MSRV, which cannot run offline with the toolchain here.
- Real disk load, the measured 7.8 and 0.1 seconds, power loss, and a full disk.
- The full workspace run. Only `nvide-core` was tested.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| ADR-0029 | **DISAGREE** | B2: on Windows the core cannot drop an incomplete record and go on in the same file. The design itself is sound, and the replacement is safe at each step; wording in N3 and N5 |
| ADR-0028, the change only | **DISAGREE** | B1: a normal end can leave discarded text, and it is restored |
| P2-E5 | **DISAGREE** | B1: recovery gives back text that was discarded. B2: a kill during a write can cost the recovery on Windows. N1 should be fixed with it |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
