# Background save, withdrawn trust — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `7078aee180c17757803fda11528673d30a88dbc0`
- Range: `f9703d2..7078aee`
- Overall result: **DISAGREE on the change of ADR-0028 and on the code, because of B1. AGREE on the ledger rows. Four notes.**

The reviewer did not author or implement the change and fills no other slot. No lead review of this commit was read. The diff of the range contains `f9703d2-background-save-lead.md` as a new file, and its content was not used. The scope is withdrawn trust that cannot be stored, late failures of the trust list, the `quiet` entry, the new tests, and the changed ledger rows. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory. "Real disk" is ext4 in the home directory, `/tmp` is a `tmpfs`.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core --no-fail-fast`, real disk | passed: 81 unit tests, all integration tests (2 of them are ignored by design) |
| All unit tests, real disk, two at the same time, disk busy (I/O pressure 15 to 25 %) | **about 10 of 58 runs failed**, see N3 |
| The changed tests, real disk, one CPU shared with 3 busy loops | 8 of 8 passed |
| All unit tests, `tmpfs` | 1 of 1 passed |

Each change below was made alone, and all unit tests of `nvide-core` were run on the real disk.

| Change | Result |
| --- | --- |
| The claim compares the path as given | caught |
| `quiet` keeps a document whose save failed | caught |
| A late failure does not stop `:e!`; a new save does not forget the old failure | each caught |
| `:q` ignores a late change of trust | caught |
| Trust comes back when `:trust off` cannot be stored | caught |
| `:trust` does not end the withdrawal | caught |
| A failure to store trust is not kept until it was seen | caught |
| `:trust` ends the withdrawal also when it fails | **not caught** (N2) |
| `:q!` in the last tab looks only at failures of its document | **not caught** (N2) |
| `:qa!`, or `:q!`, does not look whether the change of trust was stored | **not caught** (N2) |
| Old messages about trust are not withdrawn | **not caught** (N2) |
| `:trust off` does not stop what runs already | not caught; the ledger says so |

Probes added to the copy:

- `:trust off` failed while `:q!`, `:qa!`, `:q`, or `:qa` was typed, with and without a poll in between. NVide stayed and showed the failure in 8 of 8 cases, and the second try left.
- A core with withdrawn trust ended, and a new one opened the same directory: B1.
- Withdrawn trust and another path or project: N1.

## `:trust` and `:trust off` before and after

The same 12 steps ran in `6bcda88` and `7078aee`. When the list is stored, messages, trust, and exit are identical, and so is a `:trust` that fails at once. Three steps differ, all on purpose: `:trust off` below a trusted directory, with a damaged list, and without a state directory. They now say that no programs run here until NVide ends, and that the list is unchanged. `:q` then leaves at once, because the failure was shown.

## Earlier findings

- N1 of `f9703d2` is fixed and tested. N2 is answered by tests that fail for the right reason, and the rest is named in the ledger. N3 is in the ledger. N4 is fixed in the ADR. N5 is unchanged and stays a note.

## Findings

- **B1 (BLOCKER), `workspace.rs:141-142`, `1675-1680`, and ADR-0028 line 26: withdrawn trust comes back when the core restarts, although NVide has not ended.**
  - `withdrawn` exists only in the memory of the core. The UI starts a new core after a crash or missed heartbeats and opens the same path again (`nvide-ui/src/lib.rs:580-590`, `787-798`). The new core reads the list, which still has the project, and programs may run. Nothing tells the user that the withdrawal is gone.
  - The ADR says "no programs run there until NVide ends or `:trust` succeeds", and the status line promises the same. Both are wrong here.
  - It needs no broken disk. `:trust off` below a trusted directory always fails to store. In a probe with `project` trusted and `project/sub` open, `:trust off` answered "no programs run here until NVide ends, …", and trust was off. A new core for the same directory had trust again, with an empty message.
  - A core that crashes is a case that Phase 2 handles and tests, and the promise is about running programs of a project that the user no longer trusts.
  - Either keep the withdrawal over a restart of the core, or say in the message and the ADR that it lasts only until the core ends or restarts. The second is enough for my agreement.
- **N1 (NOTE), `workspace.rs:1584`, `1661`: one path is remembered, as it was given.** In a probe, after a failed `:trust off` in A, A was trusted again when it was opened through a link; `A/sub` was trusted; and A was trusted again after `:trust` succeeded, or `:trust off` failed, in another project B. The UI opens only one path for each core, so nobody can reach this today. The code handles a change of project elsewhere, so it matters when that comes.
- **N2 (NOTE): rules without a test that the ledger does not name.** A failure to store trust stops `:q!` and `:qa!`, which is half of what this commit fixes; a failed `:trust` leaves the withdrawal; old messages about trust go away. The first works in 8 of 8 probes, the others by reading.
- **N3 (NOTE): unit tests depend on a disk that saves within two seconds.** With a busy disk, both of two test programs often failed at the same moment. The failing tests expect a plain `:w` or `:wq` to be done in its own answer: `a_file_is_edited_saved_reloaded_and_closed`, `a_handler_that_saves_again_ends_also_on_a_slow_disk` (line 4190), `leaving_during_a_slow_save_keeps_its_text` (line 4073), `tabs_open_switch_and_close`, and `unsaved_text_survives_a_crash_and_never_overwrites_a_newer_file`. The product did what the ADR says; one message was "the disk is still writing b".
  `who_discards_text_hears_first_that_its_save_failed` failed twice at line 4125. The new `:w b.txt` in it can cause that: when it is late, the session keeps `b.txt`; when the next session also opens late, it is not removed; then a later round has two tabs, and `:q!` closes only one. I reproduced exactly that with delays, but did not see the state in the two real failures. A separate directory for each round would avoid it.
  The disk was calmer when I tested `f9703d2`, and most of these lines are older than this range, so this is no regression of it. CI can fail in the same way.
- **N4 (NOTE), `workspace.rs:1597-1600`: `:trust off` is refused while a `:trust` is still written.** When the project was trusted already, its programs go on until the user tries again, while the ADR says that withdrawing stops them at once. By reading only. The message says that the last change is still being written.

## Documents

Apart from B1 and N4, the changed ADR sentences match the code. The slow-disk row names tests that exist, says where they run, and leaves commit, CI, and reviews PENDING. The two changed open points are true. The list of untested rules is not complete (N2). If B1 is answered by a limit instead of code, the ledger should have it as an open point.

## Not checked

- `cargo fmt`, Clippy, and the check with Rust 1.82, which cannot run here, and CI for this commit, which was not counted.
- Windows and macOS, except by reading.
- B1 with the real window. The probe used two workspaces one after the other, and the restart in the UI was read.
- A really failing disk and a power loss. Pipes, taken names, and delays stood in for them.

## Verdicts

| Item | Verdict |
| --- | --- |
| Change of ADR-0028 | **DISAGREE** (B1) |
| Code and tests | **DISAGREE** (B1) |
| Ledger rows | **AGREE** |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
