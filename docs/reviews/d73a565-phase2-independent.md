# Phase 2 third review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e`
- Range since the second review: `99f5f0b..d73a565`
- Overall result: **AGREE on all eleven items.** No blocker is open. The notes below remain.

The reviewer did not author or implement the change and fills no other slot. The scope is the Git write check for `core.worktree`, the problems of an ended server in open files, the new and changed tests, and the changed texts of ADR-0028, ADR-0031, ADR-0032, and the ledger. Items that did not change keep the basis of [`99f5f0b-phase2-independent.md`](99f5f0b-phase2-independent.md). Phase 1 being open is an accepted owner exception. This review does not approve the overall Phase 2 exit.

## Commands and results

Everything was built and run from a copy of the commit in a temporary directory with its own target directory.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked` for `nvide-core`, `nvide-git`, and `nvide-lang` | pass, navigation ignored as designed |
| Built `navigation` test, `--ignored`, pinned servers first in `PATH` | 2 passed in 27 s |
| `hostile_text_does_not_hold_up_an_answer` 3 times on one CPU shared with 3 busy loops | passed, 0.3 to 0.8 s for the whole test; each answer may take 2 s |
| `tests/git.rs` 3 times, `tests/repository.rs` 3 times, `tests/language.rs` 2 times under the same load | all passed |

Each change was made alone, and the related tests were run.

| Change | Result |
| --- | --- |
| The `core.worktree` check is removed | caught by `nothing_is_written_to_a_repository_that_core_worktree_leads_to` |
| The core ignores the list that takes back problems of an open file | caught by `old_answers_are_dropped_…` |
| The core takes any list with version 0 as a take-back | caught by `late_diagnostics_land_in_the_current_text` |
| The host does not take back problems of a server that ended | caught by `tests/host.rs` |
| The core passes 600 s instead of 50 ms as the time for colors | caught by `hostile_text_does_not_hold_up_an_answer`; one answer took 57 s |
| A lost commit is sent again | caught by `tests/git.rs`, still with the longer sleep |
| Waiting Git requests keep their old trust | caught by `tests/git.rs` |

A small program called `stage`, and `commit` where noted, on more layouts:

| Layout | Result |
| --- | --- |
| Separate Git directory; submodule (both with commit) | works |
| Project opened through a link | works |
| `core.worktree` to a subdirectory of another repository, or to another one by a relative path | refused, the other index is not created |
| Two repositories whose `core.worktree` name each other | refused, nothing written |
| `core.worktree` to a directory without a repository | refused |

## Earlier findings

| Finding | State | Basis |
| --- | --- | --- |
| Other reviewer: writes that `core.worktree` leads to another repository | Closed | All writes go through one function, `git` in `crates/nvide-git/src/write.rs:116`, which has the check |
| Other reviewer, and N3: problems of an ended server stay in open files | Closed | The host names the same path that it reported, with version 0 and an empty list, and the core clears the marks. The host sends version 0 only for a file that it does not have open, so a normal list cannot be mistaken for this |
| N1, the limit of the core was not tested | Closed | See the 600 s row. The slow answer falls into the timed part of the test |
| N2, colors that miss the limit wait for the next view | Open, note | Unchanged |
| N4, `project/../x.rs` gets a server | Open, note | The ledger says so now |
| N5, steps within one second | Closed | The hook sleeps 3 s, and the check for a second run waits 3.2 s |
| N6, the ledger said that nobody reviewed | Closed in part | The text is right now. The CI runs are still to be filled in |
| N7, untested areas | Open, note | In the ledger |

## Timeouts on a busy disk

The texts do not claim too much. The ledger gives the measurement, says that the cause fits, that the failure did not come back in 10 runs, and that it is not proven. ADR-0028 says only that the system can make the core wait. The five seconds match `QUEUE_WAIT` in `crates/nvide-ipc/src/lib.rs:22`. The numbers were not measured again, because this review was to put no heavy load on the disk.

The behaviour is acceptable for `P2-E5`. ADR-0029 promises that an answered edit is kept. A request that times out has no answer, so its edit may be missing. If the core is killed while a snapshot waits, either the old snapshot and its log or the new snapshot is there, because the log is emptied only after the rename and a log for another snapshot is ignored. The cost is a restart, not answered text.

## Findings

No blocker.

- **N8.** ADR-0032 line 23 says that a write is refused when Git finds *another* repository from the place in `core.worktree`. The code also refuses when it finds none (`crates/nvide-git/src/write.rs:121`). That is safe, and `git` started there would fail as well, but the text is narrower than the code.
- **N9.** `schemas/nrpc.capnp` lines 247 and 271 describe version 0 only as the file on the disk. Only the Rust comment says that version 0 with an empty list also takes back problems of an open file. The contract should say it in both places.
- **N10.** Three restarts in one minute use up the budget of the UI (`crates/nvide-ui/src/lib.rs:25`). A disk that stays busy for that long could therefore end the session window. This follows from reading the code and was not reproduced. Answered text would still be on the disk. The ledger could name it.

## Not checked

- CI for this commit, which was still running. The network was not used. The new tests have no green run on Windows and macOS yet.
- `cargo fmt`, Clippy, and MSRV, which cannot run offline with the toolchain here.
- Windows, macOS, and the display.
- The full workspace run. `nvide-search` and `nvide-syntax` did not change and were not run again.
- The disk measurements and the timeouts of the `lifecycle` tests.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| ADR-0029 | **AGREE** | Unchanged; its promise holds when the disk is slow |
| ADR-0030 | **AGREE** | Unchanged |
| ADR-0031 | **AGREE** | The text about ended servers now matches the code |
| ADR-0032 | **AGREE** | Writes go only to the repository that is shown; wording in N8 |
| P2.1 | **AGREE** | Unchanged |
| P2.2 | **AGREE** | Unchanged |
| P2-E1 | **AGREE** | Problems of an ended server leave open files too |
| P2-E2 | **AGREE** | Both fixtures pass with the pinned servers |
| P2-E3 | **AGREE** | The `core.worktree` case is closed and tested |
| P2-E4 | **AGREE** | The time limit of the core is tested |
| P2-E5 | **AGREE** | See the section about a busy disk |

The verdicts on P2-E1 to P2-E5 are about what the tests prove at this commit on Linux x64. A green CI run is still needed for the other platforms. This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
