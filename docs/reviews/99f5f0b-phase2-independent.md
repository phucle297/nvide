# Phase 2 second review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `99f5f0b7f3934da31a8080bb4d0d2d5cb35af9e1`
- Range since the first review: `1173c29..99f5f0b`
- Overall result: **AGREE on all eleven items.** No blocker is open. The notes below remain.

The reviewer did not author or implement the change and fills no other slot. The scope is the fixes for B1 to B7 and N1 to N7 of [`1173c29-phase2-independent.md`](1173c29-phase2-independent.md), the fixes for the other reviewer's blockers, the changed ADR and P2.2 texts, and the extended ledger. Items that did not change keep the basis of the first review. Phase 1 being open is an accepted owner exception. This review does not approve the overall Phase 2 exit.

## Commands and results

Code was changed only in a copy of the commit in a temporary directory with its own target directory.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-search -p nvide-syntax` | pass, navigation ignored as designed |
| Built `navigation` test, `--ignored`, pinned servers first in `PATH` | 2 passed in 23 s |
| `tests/git.rs` 3 times and `tests/language.rs` 2 times on one CPU shared with 3 busy loops | all passed, 5 to 6 s each |
| `hostile_text_…` once and `colors_follow_…` 15 times under the same load | all passed |

Each fix or behaviour was removed alone, and the related tests were run. The first seven rows had no test that failed at `1173c29`.

| Change | Result |
| --- | --- |
| Core never gives up on a language host that keeps ending | caught by `tests/language.rs` |
| Untrusted commit, push, and pull are allowed | caught by `tests/git.rs` |
| Search sends all matches at the end | caught by `matches_arrive_while_the_search_still_reads` |
| A damaged log is neither kept nor reported | caught by 2 tests |
| The server is not told about a cancellation | caught by `tests/host.rs` |
| Rename leaves out one place in each project | caught by both navigation tests |
| Text that equals the file stays unsaved; no message that changes are not protected | each caught by `a_damaged_log_is_reported_…` |
| Answers for old text are accepted | caught by `old_answers_are_dropped_…` |
| Any server that ends clears all problems in the core | caught by the same test |
| The host does not take back problems of a server that ended | caught by `tests/host.rs` |
| Questions go to a host that is off | caught by `tests/language.rs` |
| A lost commit is sent again | caught by `tests/git.rs` |
| Waiting Git requests keep their old trust; `:trust off` does not reach them | each caught by `tests/git.rs` |
| `GIT_` variables stay | caught by `writes_go_to_the_repository_that_is_shown` |
| Paths are not resolved; handlers run before the edits; a changed file on disk is accepted | each caught by `edits_of_a_server_stay_…` |
| A left temporary file stops a save | caught by `a_failed_save_stays_dirty_…` |
| No deadline at all, none for the query, or none for the inline parser | each caught by `hostile_text_…` |
| The core passes 600 s instead of 50 ms as the time for colors | **not caught** (N1) |

## Earlier blockers

| Blocker | State | Basis |
| --- | --- | --- |
| B1, problems of other servers | Closed | The host takes back only the files that the ended server reported. `a_server_that_ends_takes_back_only_its_own_problems` runs two servers |
| B2, stale answers | Closed | Every question keeps the version counter, and `answered` drops the answer when any text changed. ADR-0031 now says this |
| B3, budget of the language host | Closed | The test counts exactly five starts and then the "off" message |
| B4, blocked writes and hooks | Closed | Commit, push, and pull are refused, and an installed `pre-commit` hook leaves no trace |
| B5, streaming | Closed | The second file changes after the first match was found, and its new text is found |
| B6, damaged log | Closed | One test checks the kept file, another the message in the view |
| B7, hosts killed before an answer | Closed | See below |

For B7 the hosts do die before an answer. The Git host is killed only after the hook wrote its file, and the hook then sleeps for a second, so `git commit` is running and the host has not replied; the core reports "no Git". The language host is killed while a question is open that the fake server never answers; the core stops waiting with "language servers start again". The text stays in both cases, and the hook runs once.

## Findings

No blocker.

- **N1.** Nothing tests that the core uses its 50 ms limit (`crates/nvide-core/src/workspace.rs:2089`); the limit is tested only in `nvide-syntax`. A trial with 15 hostile files in nine languages gave a slowest answer of 0.13 s in an unoptimized build, and 0.54 s for a line of a million brackets, so the behaviour is right today.
- **N2.** Colors that miss the limit are not asked for again until the next view. A busy machine can so show plain text for a moment, and a pause of 50 ms in `colors_follow_edits_reloads_and_file_names` would fail it. This did not happen in 15 runs under load.
- **N3.** ADR-0031 line 29 says that the host takes back the diagnostics of a server that ended. For open files the core ignores this, because the list has version 0 (`crates/nvide-core/src/language.rs:391`). The marks of an open file stay when its server is off for good. This agrees with "they stay on screen until newer ones come", but line 29 should name the exception.
- **N4.** ADR-0031 says that links and `..` are resolved before a file counts as part of the workspace. That holds for edits. `serves` (`crates/nvide-core/src/language.rs:109`) compares the path as written, so `:e project/../x.rs` gets a language server although the file is outside. Edits to it are refused.
- **N5.** Two parts of `tests/git.rs` need several steps within the one second that the hook sleeps (line 203). Too slow a machine fails the kill part. In the trust part it passes without proving anything. A longer sleep would remove both.
- **N6.** The ledger still says "No reviewer has judged anything here", which is no longer true. Its rows name commits and CI runs from before these fixes, so none of the new tests has a named CI run. Both should be updated when a run of this commit or a later one is green. CI still checks evidence IDs for Phase 0 only.
- **N7.** Credential helpers, signing, SSH, host kills on Windows, and links and unreadable files on Windows stay untested. The ledger says so.

## Ledger

Every test that the new gate tables name exists and covers its case. The commands, platforms, and P2-A mapping that were missing are there. The external conflict is mapped now. The changed texts of ADR-0026, ADR-0032, and P2.2 say what the code does; for ADR-0031 see N3 and N4.

## Not checked

- CI for this commit. The coordinator says that it still runs, and the network was not used.
- `cargo fmt` and Clippy, which are not installed for this toolchain here, and MSRV.
- Windows, macOS, and the display.
- The full workspace run. Only the five crates above were tested.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| ADR-0029 | **AGREE** | Unchanged; its untested claims now have tests |
| ADR-0030 | **AGREE** | Unchanged |
| ADR-0031 | **AGREE** | B1 and B2 closed; wording in N3 and N4 |
| ADR-0032 | **AGREE** | The text and the code agree on supervision, trust, and the repository |
| P2.1 | **AGREE** | The rename blocks now catch a place that is left out |
| P2.2 | **AGREE** | The forms without an entry are named |
| P2-E1 | **AGREE** | B1, B2, B3 closed |
| P2-E2 | **AGREE** | Both fixtures pass with the pinned servers |
| P2-E3 | **AGREE** | B4 closed |
| P2-E4 | **AGREE** | B5 closed |
| P2-E5 | **AGREE** | B6 and B7 closed |

The verdicts on P2-E1 to P2-E5 are about what the tests prove at this commit on Linux x64. A green CI run is still needed for the other platforms. This artifact fills only the independent reviewer slot and does not approve the overall Phase 2 exit.
