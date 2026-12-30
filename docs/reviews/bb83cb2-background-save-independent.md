# Background save, withdrawn trust again — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `bb83cb239fabf33d9422f6c6d79f913aabe14afc`
- Range: `7078aee..bb83cb2`
- Overall result: **AGREE on all three items. B1 is closed. Three notes.**

The reviewer did not author or implement the change and fills no other slot. No lead review of this commit was read. The diff of the range contains `7078aee-background-save-lead.md` as a new file, and its content was not used. The scope is the answer to `7078aee-background-save-independent.md`: the wording about withdrawn trust, `:trust off` during a `:trust`, the wait for the disk in tests, and the ledger. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory. "Real disk" is ext4 in the home directory. The disk was busy during the repeated runs (I/O pressure 11 to 27 %), as it was for `7078aee`.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core --no-fail-fast`, real disk | passed: 81 unit tests, all integration tests (2 of them are ignored by design) |
| All unit tests, real disk, two at the same time | 28 of 30 passed; the two failures came at the same moment, see N1 |
| All unit tests, real disk, three at the same time | 51 of 51 passed |

For `7078aee`, about 10 of 58 such runs failed. None of the failures seen then came back; both failures here are of another kind (N1).

Each change below was made alone, and all unit tests of `nvide-core` were run on the real disk.

| Change | Result |
| --- | --- |
| `:trust off` during a `:trust` is forgotten; is not stored after it; does not count at once | each caught |
| `:trust` after that does not win again | **not caught** (N2) |
| A failed `:trust` ends the withdrawal | caught |
| `:q!` in the last tab looks only at failures of its document | caught |
| `:qa!` ignores failures | caught |
| `:qa!`, or `:q!`, does not look whether the change of trust was stored | **not caught** (N2) |
| Old messages about trust are not withdrawn | caught |
| `DISK_PATIENCE` is 30 seconds | caught |

Probes added to the copy, with the two seconds of the product:

- `:w!` to a pipe answered after 2.0 s. After it, `:e!`, `:q`, `:qa`, and a poll answered within 1 ms, `:wa` with a second document after 1.7 s, and `:qa!` left after 0.2 s.
- `:trust` to a pipe answered after 2.0 s, and `:trust off` during it after 0.2 ms, with trust off at once. When the disk went on, trust was off and the project was not in the list, whether it was trusted before or not. The longest poll took 0.6 s.
- The same with a second `:trust off`, with a `:q` being typed, and with a list that could not be changed: trust stayed off, and the failure was reported with the new wording.
- `:trust`, `:trust off`, `:trust`: the last one won.
- `:trust`, `:trust off`, `:q!`: `:q` and `:qa` were refused and said that the change can be lost. `:q!` left, and the list then had the project, because only the first change was still written. The ADR says that `:q!` can lose the change.

## Tests and a slow answer of the product

The wait is two seconds in the product and 30 in unit tests. The integration tests use the real core with two seconds. I found no test that now accepts an answer which it refused before: the tests with a pipe wait 0.1 seconds in the blocked command, and `a_slow_save_is_reported_and_finished_later` still takes `DISK_PATIENCE` itself and asserts less than four seconds. What no unit test can see is the factor for the product, `if cfg!(test) { 15 } else { 1 }`. By reading it is right.

## Earlier findings

- **B1 closed.** The message, ADR-0028 line 26, and the new open point in the ledger say that the withdrawal ends when the core restarts. The open point also names the case of a trusted directory above.
- **N1** (one path is remembered) is unchanged and stays a note, because the window opens one path for each core. A `:trust off` during a `:trust` adds one more case of the same kind: it is stored for the project that is open when the disk answers (`workspace.rs`, `hear_trust`).
- **N2** answered except for what N2 below names. **N3** fixed for saves; N1 below is a different wait. **N4** fixed.

## Findings

No blocker.

- **N1 (NOTE): unit tests still depend on a disk that opens the session within two seconds.** Two programs that ran at the same time failed together: one in `any_keys_leave_a_view_that_fits_and_text_that_undoes` (line 2962, the text was not restored), the other with "No such file or directory" in a test whose name I did not keep. `session::PATIENCE` was not made longer for tests. With 2.3 seconds added to `Store::find`, the first fails in the same way, and four others fail with the second error. So a stall of the disk at the start explains both, and the product then says "changes are not protected". That wait is older than this range. CI can fail in this way, though rarely: 2 of 81 runs here, on a busy disk.
- **N2 (NOTE): two rules without a test.** The new test puts a failure into `failed` by hand, so nothing covers that `:q!` and `:qa!` first look whether the trust list failed just then. This part of the code did not change since `7078aee`, where it worked in 8 of 8 probes. Nothing covers that a `:trust` after `:trust off` wins; it works in a probe.
- **N3 (NOTE), `workspace.rs`, `trust`: the answer to that last `:trust` does not say that it will count.** It says only "the last change of trust is still being written", which elsewhere means that the command was refused, and then "programs may run in …" follows. Nothing runs against the user's last wish.

## Documents

The changed ADR sentence and the new open point match the code. The other sentences about trust hold now also for `:trust off` during a `:trust`. The list of untested rules in the ledger does not name N2.

## Not checked

- `cargo fmt`, Clippy, and the check with Rust 1.82, which cannot run here, and CI for this commit, which was not counted.
- Windows and macOS, except by reading.
- The restart of the core with the real window.
- A really failing disk and a power loss. Pipes, taken names, and delays stood in for them.
- The comparison of fast commands with `6bcda88` was not repeated. In this range only the wording of a failed `:trust off` changes for them, by reading.

## Verdicts

| Item | Verdict |
| --- | --- |
| Change of ADR-0028 | **AGREE** |
| Code and tests | **AGREE** |
| Ledger rows | **AGREE** |

This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
