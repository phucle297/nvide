# Background save review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `6f88d760cb5be6725e41e8514bdc2342aaac4829`
- Range: `6bcda88..6f88d76`
- Overall result: **AGREE on the change of ADR-0028. DISAGREE on the code and tests, and on the ledger rows, because of B1.**

The reviewer did not author or implement the change and fills no other slot. The scope is saving on another thread, leaving during a save, the trust list, the keys that hold a late session back, and the changed ledger rows. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory with its own target directory. "Real disk" is ext4 in the home directory, and `/tmp` is a `tmpfs` here.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core`, temporary files on the real disk | **failed**: `leaving_during_a_slow_save_keeps_its_text`, so later test programs did not run |
| That test alone, real disk | **failed** 10 of 12, 6 of 8, and 3 of 4 times |
| That test alone, `tmpfs` | passed 8 of 8 |
| All unit tests, `tmpfs` | 77 passed |
| `tests/git.rs`, `tests/language.rs`, `tests/lifecycle.rs`, `tmpfs` | all passed |
| The other five new tests, real disk, 4 times each, and 2 times on one CPU shared with 3 busy loops | all passed |

Each change was made alone, and all unit tests of `nvide-core` were run on `tmpfs`.

| Change | Result |
| --- | --- |
| Text counts as saved while the save runs; a second save starts; typing changes the step that is being saved | each caught |
| No check before writing; no second check before replacing; the temporary file stays after a failure | each caught |
| `:e!` during a save; `:q` during a save; `:qa` without the message | each caught |
| `:q!` on the last tab is refused; a failure does not stop `:q!` | each caught |
| `BufWritePost` in the middle of typing, before the save is done, or never | each caught |
| The session at the end lacks the text; a single file keeps no session | each caught |
| No further look at a running save; a second change of trust | each caught |
| A count, `Ctrl-W`, or the palette does not hold a late session back | each caught |
| Trust counts before the list is stored | **not caught** (N1) |
| No further look at a running change of trust | **not caught** (N1) |
| A change of trust is applied to another project | **not caught** (N1) |
| `:q!` closes only a tab during a save; a failure does not stop `:qa!` | **not caught** (N1) |
| `:wa` counts a running save as saved, or does not name it | **not caught** (N1) |
| Autosave during a save; a begun mapping; the file content that save-as compares with | **not caught** (N1) |
| No flush | **not caught**, needs a power loss |

### Fast saves before and after

One test ran on `6bcda88` and on this commit and printed title, state, message, events, permissions, and all files after each step. The two outputs are the same. It covers `:w` through a link, on an unchanged file, from a mapping, after an external change, with and without `!`; `:w path` to a new file, an existing one, a directory, a missing directory, and a dangling link; a read-only file; `:wa`, `:q`, `:qa`, `:wq` on a tab and on the last one; Untitled text; `:trust` twice and `:trust off`; and autosave. No temporary file stayed.

### The session after leaving during a save

| Case | Next start |
| --- | --- |
| Directory, Untitled text, `:w! new.txt`, more typed, `:q!` | `new.txt` with the text of the `:w`, unsaved |
| Directory, `a.txt`, `:w! new.txt`, more typed, `:q!` | the same |
| Single file `a.txt`, `:w! new.txt`, `:q!` | both files when started with `a.txt`; nothing when started with `new.txt` (N3) |
| Directory, `a.txt` being saved, `b.txt` changed, `:qa!` | text of `a.txt` is back, the change of `b.txt` is discarded |

## Findings

### B1, BLOCKER: a finished save removes the temporary file of the next one

`Replacement::replace` (`crates/nvide-core/src/document.rs`) renames the temporary file, waits for the directory to reach the disk, and then drops `self`. `Drop` removes `self.temporary`, although that name is free since the rename. The name holds only the process number and an attempt, so another save to the same target takes it again in that time. The first save then deletes the file of the second one, and the second fails with "No such file or directory".

- **The evidence fails.** `leaving_during_a_slow_save_keeps_its_text` waits until the target is a file and saves it again at once from a second workspace in the same process. On a real disk that save fails, the text stays unsaved, and `:q` does not leave. With the only change that nothing is removed after the rename, the test passed 8 of 8 times on the same disk. On `tmpfs`, where a flush costs nothing, it passes without that change.
- **The product can do it too.** Two documents that are saved to one target at about the same time, for example with `:w! path` while the document of that path is still being saved, share the name. In a trial with two documents and 200 different delays, the second save failed 103 times. The failure is reported and the text stays unsaved, so nothing is lost. One document alone is not affected, because it refuses a second save.

After the rename, `Replacement` must not remove anything.

### Notes

- **N1.** Nine rules have no test, see the table. The most important one is trust: `trust_counts_when_a_slow_disk_has_stored_it` never checks that the project is *not* trusted while the disk is late. When trust counted at once, the test still passed. A trial showed that the code is right. Second is that a failure stops `:qa!`, which is the only thing between the user and discarded text.
- **N2.** ADR-0028 says that after two seconds the status line says that the disk is still writing. Autosave does not say so: with a save that took three seconds, the core was silent for two seconds, showed no message, and then showed "saved …". Before this change it reported nothing either.
- **N3.** For a single file, the text of a slow `:w! new.txt` is kept in the session of the file that NVide was started with. Whoever starts `nvide new.txt` next sees nothing of it. The ADR says "also for a single file" and could name this.
- **N4.** `:w` during a running save runs the `BufWritePre` handlers before it is refused, so a formatter can change the text without a save.
- **N5.** While a save to a new path runs, the document keeps its old path. `:e` of the new path then opens a second document of it. By reading, a later `:w` there reports a changed file.
- **N6.** `:qa!` "leaves and keeps the text for the next start". It keeps what the last `:w` had, not what was typed after it, and not other changed files. The message could be read as more.

## Windows, by reading

The temporary file is closed before the rename, and the handle that checks whether the target is writable is closed at once. The rename is the same call as before. New is that the main thread can read the target at the same moment. The standard library opens files so that others may rename them, and a refused rename would be reported and leave the text unsaved. After an error in `write_all`, the file is removed while its handle is open, which Windows allows for such handles. None of this was run, and all new tests with a pipe run only on Unix.

## Documents

- **ADR-0028:** every changed sentence was compared with the code. Apart from N2 and N3 they match, also the check before the replacement, the refusals, the session after `:q!`, and the event that waits. The answer to N1 of the last review is in the code for a count, `Ctrl-W`, and a mapping.
- **Ledger:** the new open points are correct, also the leftover temporary file and the conflict after a crash. The row about a slow disk names a test that fails (B1) and a test that does not show what its name says (N1). It is marked PENDING, which is right.

## Not checked

- CI for this commit, which was still running. The network was not used.
- Windows, macOS, and the display.
- `cargo fmt`, Clippy, and MSRV, which cannot run offline with the toolchain here.
- The full workspace run. Only `nvide-core` was tested.
- Power loss, a full disk, and heavy disk load.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| The change of ADR-0028 | **AGREE** | The rules are sound and match the code; wording in N2 and N3 |
| Code and tests | **DISAGREE** | B1 |
| Ledger rows and open points | **DISAGREE** | B1: a named test fails on a real disk. Nothing else stands against them |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
