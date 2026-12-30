# Background save re-review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `f9703d26642c87c935ce4a958299a70dd90ec411`
- Range: `6f88d76..f9703d2`
- Overall result: **AGREE on all three items. B1 is closed. Five notes.**

The reviewer did not author or implement the change and fills no other slot. `f9703d2-background-save-lead.md` is not mine and was not read. The scope is the answer to `6f88d76-background-save-independent.md`, late failures, the claim on a target, `:trust off`, and the changed ledger rows. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory. "Real disk" is ext4 in the home directory, `/tmp` is a `tmpfs`.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core --no-fail-fast`, real disk | passed: 80 unit tests, all integration tests (2 of them are ignored by design) |
| All unit tests, real disk, two at the same time | 12 of 12 passed |
| The seven tests with `slow` in the name, and `who_discards_text_…`, real disk, four at the same time | 24 of 24 passed |
| All unit tests, real disk, one CPU shared with 3 busy loops | 1 of 1 passed; there was time for only one run |
| All unit tests, `tmpfs` | 5 of 5 passed |

Each change below was made alone, and all unit tests of `nvide-core` were run on the real disk.

| Change | Result |
| --- | --- |
| No claim | the test does not pass: it waits, by reading for 60 seconds, and then fails. I stopped it after 20 to 55 seconds and did not see the failure itself |
| The claim is never released | caught |
| The claim compares the path as given, not the real one | **not caught** (N2) |
| The temporary name is removed also after the rename | not caught; the claim now covers that moment too |
| A late failure is not kept; does not stop `:q!`; does not stop `:qa!`; counts as seen while a command is typed; is never seen | each caught |
| A late failure does not stop `:e!` | **not caught** (N2) |
| A new save does not forget the old failure | **not caught** (N2) |
| A save is refused only after `BufWritePre` | caught |
| The late save of a handler raises its event again | caught |
| `:e` ignores the name that is being saved; "still writing" is not withdrawn | each caught |
| Autosave does not say that the disk is late; `:wa` does not say it | **not caught** (N2; the ledger names `:wa`) |
| Trust stays while `:trust off` is written; `:qa` ignores it | each caught |
| `:trust off` does not stop what runs already; `:q` ignores a late change of trust; no further look at it | **not caught** (N2) |
| No further look at a save; `:q!` closes the tab; a begun mapping does not count | each caught |

Probes added to the copy:

- Two new documents were saved to one new file 200 times with delays from 0 to 12 ms, the second through a linked directory. Exactly one was saved each time.
- A failure that arrived while `:e` was typed stopped `:e!`, and the text stayed.
- After a failure that arrived while `:w` was typed, `:w!` saved, said only that, and `:qa` left.
- A failure of another tab showed after `:q!` closed a tab, and NVide did not leave.

## Fast saves before and after

The same 25 steps ran in `6bcda88` and `f9703d2`: `:w` through a link, on a clean file, from a mapping, after an outside change with and without `!`; `:w path` for a new, existing, linked, and impossible target; a read-only file; `:wa`, `:q`, `:qa`, `:wq` in a tab and in the last one; Untitled; `:trust` twice and `:trust off`; autosave. Titles, messages, events, exit, contents, and file modes were identical.

## Earlier findings

- **B1 closed.** The temporary name is given up after the rename (`document.rs:428`), and the claim covers check, write, and rename.
- **N1** answered for trust before it is stored, `:qa!`, `:q!` on a tab, trust and another project, autosave during a save, a begun mapping, and the content under a save-as. What is left is in N2.
- **N2, N4, N5, N6** fixed in the code. **N3** fixed in the ADR.

## Findings

No blocker.

- **N1 (NOTE), `workspace.rs:1053-1056` and `1026`: an event can be lost after a failure.** When a handler saves again, that save is late, and it then fails, the document stays in `quiet`. The next late save of that document, which the user asked for with `:w`, succeeds without `BufWritePost`. A probe that calls `after_save` during a late save, as the author's test does, showed it: `quiet` still held the document after the failure, and the next late save reported "saved" without the handler's text. ADR-0028 allows that only for the handler's own save. Removing the entry on a failure is enough.
- **N2 (NOTE): rules without a test.** `:e!` stops for a late failure; a new save forgets the old failure; the late message of autosave; `:trust off` stops the language server and Git that run already; `:q` is held by a late change of trust; the further look at such a change. The open point in the ledger names only `:wa` and the flush. The first and the later ones work by probe or by reading.
  `two_documents_are_not_saved_to_one_file_at_once` also passes for the wrong reason in one point. Its "other name" is `./a.txt`, and `PathBuf` ignores `.` when it compares, so the test passes without `canonicalize`. A linked directory would test it. The probe above shows that the code is right.
- **N3 (NOTE), `document.rs:342-352`: two spellings of a new file.** Where the file system ignores case (Windows, usually macOS), `A.txt` and `a.txt` get two claims while neither exists, so two documents could still overwrite each other in that moment. By reading only.
- **N4 (NOTE), ADR-0028 line 26.** "`:q` waits until that is stored" means that `:q` and `:qa` are refused, and that also holds for a late `:trust`, not only for withdrawing.
- **N5 (NOTE), `workspace.rs:606-610`.** `withdraw` splits the message at `"; "`. A file name that contains it leaves a piece of the old message. By reading only; only the display is affected.

## Documents

Apart from N4, the changed ADR sentences match the code. The slow-disk row names tests that exist, says where they run, and leaves commit, CI, and reviews PENDING. The open point about a crash after a slow save matches the code: the answer comes after the directory is flushed. The list of untested rules is true but not complete (N2).

## Not checked

- `cargo fmt`, Clippy, and the check with Rust 1.82, which cannot run here, and CI for this commit, which was not counted.
- Windows and macOS, except by reading.
- A really slow or failing disk and a power loss. Pipes, taken names, and delays stood in for them.
- A failing `:trust off`, except by reading: it is reported, and programs may run again.

## Verdicts

| Item | Verdict |
| --- | --- |
| Change of ADR-0028 | **AGREE** |
| Code and tests | **AGREE** |
| Ledger rows | **AGREE** |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
