# Phase 2 evidence ledger

Status: OPEN — IMPLEMENTATION COMPLETE, INDEPENDENT REVIEW PENDING

Prepared-by principals: `agent:claude-code`

On 2026-12-28 the project owner directed implementation to start before the Phase 1 exit gates close. Phase 1 stays open. No reviewer has judged anything here.

| Requirement | Evidence | Commit | CI run | Reviewer |
| --- | --- | --- | --- | --- |
| `P2-R1` | [`host.rs`](../../crates/nvide-lang/tests/host.rs) runs the host against a server process that crashes, hangs, sends garbage, and never starts, and checks the text it knows after a restart. [`language.rs`](../../crates/nvide-core/tests/language.rs) does the same through a core and kills the host. `questions_get_one_answer_or_a_reason` covers cancellation. Contract: [ADR-0031](../adr/ADR-0031-phase-2-language-host.md) | `f47d9f4` | [52246177529](https://github.com/phucle297/nvide/actions/runs/52246177529) | PENDING |
| `P2-R2` | The same tests, `edits_fit_together_or_are_refused`, `suggestions_that_make_sense_are_kept`, and `late_diagnostics_land_in_the_current_text` in [`language.rs`](../../crates/nvide-core/src/language.rs). The features with real servers are under `P2-E2`. | `f47d9f4` | [52246177529](https://github.com/phucle297/nvide/actions/runs/52246177529) | PENDING |
| `P2-R2`, `P2-R3`, `P2-E2` | [`navigation.rs`](../../crates/nvide-core/tests/navigation.rs) runs every block of the Rust and TypeScript fixtures through a core, its host, and the pinned servers. CI runs it in the `navigation` job. Contract: [P2.1](../phase-2/P2.1-navigation-fixtures.md) | `1ba3e64` | [52447786806](https://github.com/phucle297/nvide/actions/runs/52447786806) | PENDING |
| `P2-R3` (gutter) | `problems_color_the_text_and_the_line_number` in [`editor.rs`](../../crates/nvide-core/src/editor.rs) | `d779ccb` | [52447786806](https://github.com/phucle297/nvide/actions/runs/52447786806) | PENDING |
| `P2-R4`, `P2-E3` | [`repository.rs`](../../crates/nvide-git/tests/repository.rs) reads repositories that the Git command line made; `a_repository_runs_no_program_before_it_is_trusted` covers untrusted reads. [`git.rs`](../../crates/nvide-core/tests/git.rs) runs a core and its host. Hunks, lines, files, hooks, commit, push, pull, a rejected push, and conflicts are covered with real repositories. Contract: [ADR-0032](../adr/ADR-0032-phase-2-git-host.md) | `fbe7609` | [52256231896](https://github.com/phucle297/nvide/actions/runs/52256231896) | PENDING |
| `P2-R3` (palette) | The tests of [`palette.rs`](../../crates/nvide-core/src/palette.rs), and `the_palette_covers_the_center_and_types_its_entries` and `the_palette_opens_files_of_the_project` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs). Symbols are out of scope. Contract: [P2.2](../phase-2/P2.2-command-palette.md) | `fe87ac8` | [52284343891](https://github.com/phucle297/nvide/actions/runs/52284343891) | PENDING |
| `P2-R5`, `P2-E4` | [`nvide-search`](../../crates/nvide-search/src/lib.rs) tests: ignore files, links, binary and unreadable files, order, limit, and cancellation. `a_project_search_lists_places_and_opens_them` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs). Contract: [ADR-0030](../adr/ADR-0030-phase-2-project-search.md) | `d6e8f9f` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | PENDING |
| `P2-R6`, `P2-E4` | `samples_match_their_golden_styles` and the Rust and Lua goldens in [`nvide-syntax`](../../crates/nvide-syntax/src/lib.rs) | `72b597a` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | PENDING |
| `P2-R7`, `P2-E5` | `no_answered_key_is_lost_whenever_the_core_is_killed` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) kills a real core 12 times during and after requests; without the log it fails. `a_log_gives_back_every_whole_record_and_no_damage_goes_unnoticed` in [`session.rs`](../../crates/nvide-core/src/session.rs) cuts and changes the log at every byte. `any_keys_leave_a_view_that_fits_and_text_that_undoes` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs) recovers after random keys. Contract: [ADR-0029](../adr/ADR-0029-phase-2-recovery-log.md) | `c7c997b` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | PENDING |
| `P2-R7`, `P2-E5` (UI and hosts) | `a_ui_that_dies_during_a_key_loses_no_answered_text` and `losing_the_terminal_host_leaves_the_editor_usable` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs); the tests of [`git.rs`](../../crates/nvide-core/tests/git.rs) and [`language.rs`](../../crates/nvide-core/tests/language.rs) kill their hosts on Linux and macOS | `98aefdc` | [52447786806](https://github.com/phucle297/nvide/actions/runs/52447786806) | PENDING |

## Exit gate `P2-E1`

| Case | Evidence |
| --- | --- |
| Forced restart, full resync | `a_restarted_server_knows_the_current_text` in [`host.rs`](../../crates/nvide-lang/tests/host.rs); [`language.rs`](../../crates/nvide-core/tests/language.rs) for a server and for the host |
| Budget exhaustion | `a_server_that_keeps_ending_stays_off` |
| Cancellation | `questions_get_one_answer_or_a_reason` |
| Version mismatch | `core_process_enforces_version_handshake` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) |
| Stale results | `late_diagnostics_land_in_the_current_text` in [`language.rs`](../../crates/nvide-core/src/language.rs) |
| Malformed results | `messages_survive_the_wire_and_a_bad_body_does_not_end_the_stream` in [`message.rs`](../../crates/nvide-lang/src/message.rs), `edits_fit_together_or_are_refused` |
| Several servers | Cannot conflict: ADR-0031 allows one server for each language |

## Open points for reviewers

- P2.1, P2.2, and ADR-0029 to ADR-0032 are PROPOSED. The owner authorized implementation before review; that is not a verdict.
- Phase 1 has not exited. Its 14 days of use and its cold starts need a person.
- On 2026-12-28 `no_answered_key_is_lost_whenever_the_core_is_killed` timed out twice on a development machine right after a build, at least once at the first request to a restarted core. It passed 37 times in a row after that. A disk that was still busy with the build would explain it, but that is not proven.
- No test kills the language or Git host on Windows.
- `Cmd-Shift-P` has only been tested in code, not on a Mac.
