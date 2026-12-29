# Phase 2 review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `1173c298e4ee0f396de1abc746e8d6ee5eba1ae5`
- Product range: `83158a0..1173c29` (first Phase 2 commit `5d92926`)
- Overall result: **DISAGREE on ADR-0031, P2-E1, P2-E3, P2-E4, and P2-E5. AGREE on the other six items.**

The reviewer did not author or implement the change and fills no other slot. The scope is ADR-0029 to ADR-0032, P2.1, P2.2, the Phase 2 ledger, P2-R1…P2-R7 and P2-E1…P2-E5, the tests they cite, the CI workflow, dependencies, and Markdown/HTML parity of the Phase 2 plan. The emphasis is whether each test fails when the behaviour is broken. Phase 1 being open is an accepted owner exception and is not held against any item. This review does not approve the Phase 2 exit.

## Commands and results

All changes to code were made in a copy of the commit in a temporary directory with its own target directory. No tracked file was changed.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-lang -p nvide-git -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-search -p nvide-syntax` | pass, navigation ignored as designed |
| built `navigation` test, `--ignored`, pinned servers first in `PATH`, from `crates/nvide-core` | 2 passed in 25 s |
| Comparison of the P2.2 table with `COMMANDS` in `palette.rs` by script | 34 and 34 entries, equal in order, key, argument, description, and *line* mark |

Broken on purpose, one at a time, then the related tests were run:

| Change | Result |
| --- | --- |
| Log records are never written | caught by 2 tests in `lifecycle.rs` and by `any_keys_…` |
| Filters of an untrusted repository are kept | caught by `a_repository_runs_no_program_before_it_is_trusted` |
| No trust check at all in the Git host | caught by `tests/git.rs` |
| An unreadable file ends the search | caught by `unreadable_files_do_not_stop_the_search` |
| A lost language host is not started again | caught by `tests/language.rs` |
| `Host::cancel` does nothing | caught by `tests/host.rs` |
| Core never gives up on a language host that keeps ending | **not caught** (B3) |
| Untrusted commit, push, and pull are allowed; only staging is blocked | **not caught** (B4) |
| Search collects everything and sends it once at the end | **not caught** (B5) |
| A damaged log is neither kept nor reported | **not caught** (B6) |
| The server is not told about a cancellation | **not caught** (N1) |
| Rename leaves out one required place in each project, and every reference gets column 0 | **not caught** by `navigation.rs` (N2) |
| Recovered text that equals the file stays unsaved | **not caught** (N3) |

Two added unit tests that state the expected behaviour failed on the unchanged product code (B1, B2).

## Findings

### Blockers

**B1 — One server's failure removes the other server's problems.** `crates/nvide-core/src/language.rs:287`. Any `Server` event other than `Ready` clears the problems of every file. Scenario: rust-analyzer reported errors in files that are not open; the user opens a `.js` file and `typescript-language-server` is not installed or ends; the Rust problems disappear from `:problems`, and rust-analyzer does not send an unchanged list again. A test that polls a Rust diagnostic and then `typescript-language-server` `Off` finds 0 files with problems instead of 1. P2-E1 requires evidence for multi-server conflicts. The ledger says several servers "cannot conflict", which is false, and no test runs two servers. Affects P2-R3, P2-E1, ADR-0031.

**B2 — Stale definitions, references, and hover text are accepted.** ADR-0031 line 36 says that an answer names the version it was made for and that the core drops answers for another version. In `schemas/nrpc.capnp`, `places`, `text`, and `completions` have no version. `crates/nvide-core/src/language.rs:296` checks only the question number, and `crates/nvide-lang/src/server.rs:426` does not compare `asked.changes`, unlike rename, format, and completion. Keys cancel a question, but text also changes without a key: `:pull`, then `gd` while the pull runs, then `reload_changed` (`workspace.rs:1729`) replaces the document, then the old answer arrives. A workspace test of this order moved the cursor to 2:4 in the new text, the place in the old text. This breaks "discard stale results" in P2-R3. `late_diagnostics_land_in_the_current_text` covers diagnostics only. Affects P2-E1, ADR-0031.

**B3 — The restart budget of `nvide-lang` has no evidence.** P2-R1 asks for ADR-0017 budgets for `nvide-lang`. The ledger cites `a_server_that_keeps_ending_stays_off`, which tests the budget of a server inside the host. The budget of the host process is separate code at `crates/nvide-core/src/language.rs:446`. With it disabled, all core unit tests and `tests/language.rs` pass. Affects P2-E1.

**B4 — Nothing shows that untrusted commit, push, pull, and hooks are blocked.** P2-E3 requires "blocked CLI writes/hooks". The only refused write in any test is staging (`crates/nvide-core/tests/git.rs:78`). Changing `_ if !trusted` at `crates/nvide-git/src/main.rs:33` to match only `Stage` lets an untrusted project run its `pre-commit` hook, and all Git tests pass. The code at this commit is correct; the required proof is missing. Affects P2-E3.

**B5 — Nothing shows that project search streams.** P2-E4 requires evidence for streaming. A search that sends all matches in one event at its end passes every test of `nvide-search` and `a_project_search_lists_places_and_opens_them`. The batch test covers the file list of the palette, not the search. Affects P2-E4.

**B6 — Handling of a corrupt log is proven only inside `replay`.** `a_log_gives_back_every_whole_record_…` calls `replay` directly. No test gives `Store::read` a damaged log: the only assertion on that field is `damaged_log: None` (`crates/nvide-core/src/session.rs:714`). Replacing line 124 so that the damaged log is not kept and not reported passes all core unit and lifecycle tests, so damage could go unnoticed by the user. P2-E5 requires evidence for a corrupt WAL and the recovery report. Affects P2-E5.

**B7 — No host is killed before an answer.** P2-E5 asks for every before/after-ACK kill, and ADR-0029 has a "before the answer" cell for the hosts. `tests/git.rs:159` and `tests/language.rs:200` kill idle hosts after the edits were answered. No test ends the language host with a question open, or the Git host during a write, where ADR-0032 also promises that the write is not repeated. Affects P2-E5.

### Notes

- **N1.** `questions_get_one_answer_or_a_reason` (`crates/nvide-lang/tests/host.rs:177`) proves that a canceled answer is ignored. It does not prove that `$/cancelRequest` is sent, although its comment says that the server answers it.
- **N2.** The rename blocks of both `expected.txt` files check three lines each. They do not check `Self { side }` in `rust/src/shapes/square.rs` or `this.side = side` in `typescript/src/square.ts`. With those places not renamed, neither project is correct, and the test passes. The runner also compares only the line of a reference, not its column. The fake-server test in `tests/language.rs` covers the number of edits and the column after `Enter`, so P2.1 and P2-E2 still stand together with it. The missing lines should be added.
- **N3.** No test covers these claims of ADR-0029: recovered text that equals the file is not unsaved (`workspace.rs:2197`), and the message "changes are not protected".
- **N4.** ADR-0032 says that the core supervises the Git host "in the same way" as `nvide-lang`. It has no backoff and no budget; the next request starts it again. The text should say so.
- **N5.** The ledger does not cite `unsaved_text_survives_a_crash_and_never_overwrites_a_newer_file`, the test that proves the external conflict of P2-E5.
- **N6.** The plan asks each ledger entry for a command, environment, result, and date, and P2-E1…P2-E5 map to P2-A1…P2-A5. The Phase 2 ledger has none of these and never names a P2-A ID. CI checks IDs for Phase 0 only. This must be fixed before the overall exit.
- **N7.** P2.2 does not say why `:sp path`, `:vs path`, and `:grep` without text are left out. No test compares the document with the code; they are equal today.
- **N8.** Platform gaps: kills of the language and Git hosts, links, and unreadable files are tested only on Unix. The navigation tests run only on Linux x64. The ledger or P2.1 states the first and last of these.
- **N9.** No test covers a credential helper. The Git host passes on the user's environment and settings, so this is only read from the code.

## Checked without a finding

- Each navigation block needs a right answer twice in a row. Definitions compare file, line, and column exactly. All seven features have a block in both languages.
- Each of the eight grammars has a golden with exact text and style, and incremental parses equal full parses.
- Git tests cover hunk and line staging, a failing hook, an empty commit, a rejected push, and a pull with a conflict, with real repositories.
- The Phase 2 gate status in `docs/plan/README.md` and `docs/plan/index.html` is the same, and the requirements and exclusions agree.
- The crate edges in the manifests match the list that CI enforces. No signature help, code action, workspace symbol, or other excluded feature was found.

## Not checked

- CI runs, because the network was not used. The green run on `98aefdc` is taken from the task.
- Windows and macOS, `Cmd-Shift-P` on a Mac, and the display.
- MSRV: `cargo check` with the local Rust 1.82 stopped because it did not find `capnpc` offline.
- The timeout of `no_answered_key_…` that the ledger reports did not occur here.

## Verdicts

| Item | Verdict | Basis |
| --- | --- | --- |
| ADR-0029 | **AGREE** | The code does what the contract says; the missing proof is counted under P2-E5 |
| ADR-0030 | **AGREE** | The code matches the decision |
| ADR-0031 | **DISAGREE** | B1, B2 |
| ADR-0032 | **AGREE** | The code matches the decision, except the wording in N4 |
| P2.1 | **AGREE** | Pinned, runnable, and strict for definitions; see N2 |
| P2.2 | **AGREE** | The inventory equals the code; see N7 |
| P2-E1 | **DISAGREE** | B1, B2, B3 |
| P2-E2 | **AGREE** | Both fixtures pass with the pinned servers; see N2 |
| P2-E3 | **DISAGREE** | B4 |
| P2-E4 | **DISAGREE** | B5 |
| P2-E5 | **DISAGREE** | B6, B7 |

This artifact fills only the independent reviewer slot for the items above. It does not stand in for the phase lead or tech lead, and it does not approve the overall Phase 2 exit.
