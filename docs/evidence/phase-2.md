# Phase 2 evidence ledger

Status: OPEN — IMPLEMENTATION REVIEWED, WAITING FOR THE PHASE 1 EXIT

Prepared-by principals: `agent:claude-code`

On 2026-12-28 the project owner directed implementation to start before the Phase 1 exit gates close. Phase 1 stays open. [`docs/reviews`](../reviews) holds what the reviewers found at each commit.

Everything below runs with the first command on Windows x64, macOS arm64, macOS x64, and Linux x64 in [`ci.yml`](../../.github/workflows/ci.yml), and the navigation tests with the second one on Linux x64. A row passed first in the CI run that it names. Every test below passed on 2026-12-29 in run [52457135368](https://github.com/phucle297/nvide/actions/runs/52457135368) for `d73a565`, the commit that both reviewers judged. The session file of ADR-0029 changed after that. Both reviewers judged it at `91e3f51`, and every test passed again in run [52487950599](https://github.com/phucle297/nvide/actions/runs/52487950599). Saving on another thread came after that. Both reviewers judged it at `bb83cb2`, and every test passed again in run [52685512761](https://github.com/phucle297/nvide/actions/runs/52685512761).

```bash
cargo test --workspace --all-targets --all-features --locked
cargo test --locked -p nvide-core --test navigation -- --ignored
```

| Work package | Requirements |
| --- | --- |
| `P2-A1` | `P2-R7` and the marks of `P2-R3` |
| `P2-A2` | `P2-R1`, `P2-R2`, `P2-R3` |
| `P2-A3` | `P2-R4`, `P2-R5` |
| `P2-A4` | `P2-R6` and the palette of `P2-R3` |
| `P2-A5` | `P2-E2`, `P2-E5` |

| Requirement | Evidence | Commit | CI run | Reviewer |
| --- | --- | --- | --- | --- |
| `P2-R1` | [`host.rs`](../../crates/nvide-lang/tests/host.rs) runs the host against a server process that crashes, hangs, sends garbage, and never starts, and checks the text it knows after a restart. [`language.rs`](../../crates/nvide-core/tests/language.rs) does the same through a core and kills the host. `questions_get_one_answer_or_a_reason` covers cancellation. Contract: [ADR-0031](../adr/ADR-0031-phase-2-language-host.md) | `f47d9f4` | [52246177529](https://github.com/phucle297/nvide/actions/runs/52246177529) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R2` | The same tests, `edits_fit_together_or_are_refused`, `suggestions_that_make_sense_are_kept`, and `late_diagnostics_land_in_the_current_text` in [`language.rs`](../../crates/nvide-core/src/language.rs). The features with real servers are under `P2-E2`. | `f47d9f4` | [52246177529](https://github.com/phucle297/nvide/actions/runs/52246177529) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R2`, `P2-R3`, `P2-E2` | [`navigation.rs`](../../crates/nvide-core/tests/navigation.rs) runs every block of the Rust and TypeScript fixtures through a core, its host, and the pinned servers. CI runs it in the `navigation` job. Contract: [P2.1](../phase-2/P2.1-navigation-fixtures.md) | `1ba3e64` | [52447786806](https://github.com/phucle297/nvide/actions/runs/52447786806) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R3` (gutter) | `problems_color_the_text_and_the_line_number` in [`editor.rs`](../../crates/nvide-core/src/editor.rs) | `d779ccb` | [52447786806](https://github.com/phucle297/nvide/actions/runs/52447786806) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R4`, `P2-E3` | [`repository.rs`](../../crates/nvide-git/tests/repository.rs) reads repositories that the Git command line made; `a_repository_runs_no_program_before_it_is_trusted` covers untrusted reads. [`git.rs`](../../crates/nvide-core/tests/git.rs) runs a core and its host. Hunks, lines, files, hooks, commit, push, pull, a rejected push, and conflicts are covered with real repositories. Contract: [ADR-0032](../adr/ADR-0032-phase-2-git-host.md) | `fbe7609` | [52256231896](https://github.com/phucle297/nvide/actions/runs/52256231896) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R3` (palette) | The tests of [`palette.rs`](../../crates/nvide-core/src/palette.rs), and `the_palette_covers_the_center_and_types_its_entries` and `the_palette_opens_files_of_the_project` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs). Symbols are out of scope. Contract: [P2.2](../phase-2/P2.2-command-palette.md) | `fe87ac8` | [52284343891](https://github.com/phucle297/nvide/actions/runs/52284343891) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R5`, `P2-E4` | [`nvide-search`](../../crates/nvide-search/src/lib.rs) tests: ignore files, links, binary and unreadable files, order, limit, and cancellation. `a_project_search_lists_places_and_opens_them` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs). Contract: [ADR-0030](../adr/ADR-0030-phase-2-project-search.md) | `d6e8f9f` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R6`, `P2-E4` | `samples_match_their_golden_styles` and the Rust and Lua goldens in [`nvide-syntax`](../../crates/nvide-syntax/src/lib.rs) | `72b597a` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |
| `P2-R7`, `P2-E5` | `no_answered_key_is_lost_whenever_the_core_is_killed` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) kills a real core 12 times during and after requests; without the log it fails. `a_file_gives_back_every_whole_record_and_no_damage_goes_unnoticed` in [`session.rs`](../../crates/nvide-core/src/session.rs) cuts and changes the file at every byte. `any_keys_leave_a_view_that_fits_and_text_that_undoes` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs) recovers after random keys. Contract: [ADR-0029](../adr/ADR-0029-phase-2-recovery-log.md) | `91e3f51` | [52487950599](https://github.com/phucle297/nvide/actions/runs/52487950599) | [lead](../reviews/91e3f51-session-file-lead.md), [independent](../reviews/91e3f51-session-file-independent.md): AGREE |
| `P2-R7`, `P2-E5` (UI and hosts) | `a_ui_that_dies_during_a_key_loses_no_answered_text` and `losing_the_terminal_host_leaves_the_editor_usable` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs); the tests of [`git.rs`](../../crates/nvide-core/tests/git.rs) and [`language.rs`](../../crates/nvide-core/tests/language.rs) kill their hosts on Linux and macOS | `98aefdc` | [52447786806](https://github.com/phucle297/nvide/actions/runs/52447786806) | [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md): AGREE |

## Exit gate `P2-E1`

| Case | Evidence |
| --- | --- |
| Forced restart, full resync | `a_restarted_server_knows_the_current_text` in [`host.rs`](../../crates/nvide-lang/tests/host.rs); [`language.rs`](../../crates/nvide-core/tests/language.rs) for a server and for the host |
| Budget exhaustion | `a_server_that_keeps_ending_stays_off` for a server, `a_language_host_that_keeps_ending_stays_off` for the host |
| Cancellation | `questions_get_one_answer_or_a_reason` |
| Version mismatch | `core_process_enforces_version_handshake` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) |
| Stale results | `old_answers_are_dropped_and_a_server_that_ends_keeps_the_problems_of_others` and `late_diagnostics_land_in_the_current_text` in [`language.rs`](../../crates/nvide-core/src/language.rs) |
| Malformed results | `messages_survive_the_wire_and_a_bad_body_does_not_end_the_stream` in [`message.rs`](../../crates/nvide-lang/src/message.rs), `edits_fit_together_or_are_refused` |
| Several servers | ADR-0031 allows one server for each language. `a_server_that_ends_takes_back_only_its_own_problems` in [`host.rs`](../../crates/nvide-lang/tests/host.rs) runs two |

## Exit gate `P2-E3`

| Case | Evidence |
| --- | --- |
| Untrusted reads | `a_repository_runs_no_program_before_it_is_trusted` in [`repository.rs`](../../crates/nvide-git/tests/repository.rs) |
| Blocked writes and hooks; on Linux and macOS also trust that is withdrawn during a write | `the_changed_files_are_listed_and_follow_a_save` in [`git.rs`](../../crates/nvide-core/tests/git.rs) |
| Hunks, lines, commit, push, pull, and their errors | The other tests of `repository.rs` |
| The right repository | `writes_go_to_the_repository_that_is_shown` in `git.rs`, `nothing_is_written_to_a_repository_that_core_worktree_leads_to` in `repository.rs` |

## Exit gate `P2-E4`

| Case | Evidence |
| --- | --- |
| Eight grammars | `rust_matches_its_golden_styles`, `lua_matches_its_golden_styles`, and `samples_match_their_golden_styles` in [`nvide-syntax`](../../crates/nvide-syntax/src/lib.rs) |
| Hostile text | `hostile_text_gets_no_more_time_than_allowed`, and `hostile_text_does_not_hold_up_an_answer` in `workspace.rs` |
| Ignores, links, binaries | `matches_come_in_order_and_ignored_binary_and_linked_files_are_left_out` in [`nvide-search`](../../crates/nvide-search/src/lib.rs) |
| Permissions | `unreadable_files_do_not_stop_the_search` |
| Cancellation | `a_search_stops_at_its_limit_and_when_nobody_listens` |
| Streaming | `matches_arrive_while_the_search_still_reads` |

## Exit gate `P2-E5`

| Case | Evidence |
| --- | --- |
| Core killed before and after answers | `no_answered_key_is_lost_whenever_the_core_is_killed` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) |
| Core killed while the session file is replaced | `no_answered_text_is_lost_while_the_session_file_is_replaced`; `a_long_file_is_replaced_and_every_step_can_be_the_last` in [`session.rs`](../../crates/nvide-core/src/session.rs) |
| Disk that is slow or fails during `:w` | `a_slow_save_is_reported_and_finished_later`, `leaving_during_a_slow_save_keeps_its_text`, `who_discards_text_hears_first_that_its_save_failed`, `a_handler_that_saves_again_ends_also_on_a_slow_disk`, `autosave_waits_for_a_slow_save`, `trust_counts_when_a_slow_disk_has_stored_it`, `withdrawn_trust_stays_away_when_it_cannot_be_stored` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs); `a_slow_save_is_not_waited_for_and_counts_only_when_done`, `a_slow_save_overwrites_nothing_that_came_meanwhile`, `two_documents_are_not_saved_to_one_file_at_once` in [`document.rs`](../../crates/nvide-core/src/document.rs). They run on Unix, and those of trust on Linux. At `bb83cb2`, run [52685512761](https://github.com/phucle297/nvide/actions/runs/52685512761), [lead](../reviews/bb83cb2-background-save-lead.md), [independent](../reviews/bb83cb2-background-save-independent.md): AGREE |
| A disk that creates no file, simulated on Linux and macOS | `a_disk_that_creates_nothing_stops_neither_edits_nor_snapshots` in `session.rs`, `a_busy_disk_is_reported_at_the_start_and_does_not_stop_typing` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs); on Linux `a_session_that_opens_late_is_taken_when_nobody_types` and `a_late_session_mixes_with_no_other_text` there |
| Sessions of the first format | `a_session_of_the_first_format_is_read_and_replaced` and `a_file_that_was_just_begun_hides_no_session_of_the_first_format` in `session.rs` |
| Discarded text stays away on a slow disk | `discarded_text_does_not_come_back_when_an_earlier_removal_is_late` in `session.rs` |
| UI lost before and after an answer, alone and with the core | `a_ui_that_dies_during_a_key_loses_no_answered_text` |
| Terminal host | `losing_the_terminal_host_leaves_the_editor_usable` |
| Language host, idle and with a question open | [`language.rs`](../../crates/nvide-core/tests/language.rs), Linux and macOS |
| Git host, idle and during a commit | [`git.rs`](../../crates/nvide-core/tests/git.rs), Linux and macOS |
| Damaged log and the report | `a_file_gives_back_every_whole_record_and_no_damage_goes_unnoticed` and `one_editor_holds_a_session_and_a_damaged_file_is_kept` in [`session.rs`](../../crates/nvide-core/src/session.rs), `a_damaged_log_is_reported_and_text_that_reached_the_file_is_saved` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs) |
| External conflicts | `unsaved_text_survives_a_crash_and_never_overwrites_a_newer_file` in `workspace.rs` |

## Open points

- Both reviewers are agents. Their agreement covers the implementation and the documents, not the exit of Phase 2.
- Phase 1 has not exited. Its 14 days of use and its cold starts need a person.
- Before the session was one file, two tests of `lifecycle.rs`, `no_answered_key_is_lost_whenever_the_core_is_killed` and `a_ui_that_dies_during_a_key_loses_no_answered_text`, sometimes timed out on a development machine right after a build: twice on 2026-12-28 and once on 2026-12-29. Creating or renaming a file took up to 7.8 seconds on that machine while other programs wrote to the disk, and the UI gives up on a request after five. That fits, but the failure did not come back in 10 runs under such a load, so it is not proven. The core now waits at most two seconds for a session file, and only at the start, at the end, and when the file in use failed.
- A save that a crash or `:q!` interrupts can leave its temporary file, `.<name>.nvide-<process>-<number>.tmp`, beside the target.
- When the core dies after a slow save replaced the file but before it heard so, and more was typed since the `:w`, the next start says that the file changed on disk. The text is there, and `:w!` saves it. The core hears it when the directory is on the disk too, which can take seconds.
- No test covers the count and the names that `:wa` reports for late saves, the message of a late autosave, that `:trust off` stops a running server while the disk is slow, and the flush before a file is replaced, which only a power loss would show.
- When `:trust off` cannot be stored, also because a directory above is trusted, a core that restarts after a crash reads the old list, and programs may run again. The status line said so when it failed.
- When `:trust off` is given while a `:trust` is still being written, one later key can wait up to two seconds for the disk.
- `:trust` after `:trust off` while the disk writes counts in the end, but the status line only says that the last change is still being written. No test covers it, nor that `:q!` first looks whether a change of trust has just failed.
- Unit tests still expect a session to open within two seconds, so a very busy disk can fail one: 2 of 81 runs did.
- Where a file system ignores case, two new files such as `A.txt` and `a.txt` that are saved at the same time on a slow disk can still overwrite each other.
- Opening a file, and looking whether it changed, still read on the thread that answers. No measurement shows that reading takes that long.
- When the system never lets the core create the next session file, the core goes on in the current one. Nothing is lost, but the file grows and nobody is told.
- A late session that is set aside is named in the status line before its file has that name. When the core ends in between, the next start does not mention the kept file.
- While someone stays in insert mode without typing, a late session that is ready still counts as a busy disk in the status line.
- No test covers the end as a reason not to take a late session, or the report about a damaged file when a session of the first format is used instead.
- Adding to an open file can also wait when the system has no room left for unwritten data. In the measurement above it took less than 0.1 seconds.
- ADR-0032 says that a write is refused when Git finds another repository. It is refused also when Git finds none there. The schema file does not say that an empty list with version 0 takes back the problems of an open file; the Rust type does.
- No test kills the language or Git host on Windows. Links and unreadable files are also tested only on Linux and macOS.
- In a project that was opened through a link, a rename is refused when the server names the real path of an open file.
- Nothing limits the time and memory for parsing a hostile file under 4 MiB. It happens on a thread of its own, so typing goes on, but the colors of other files wait.
- A file that is opened as `project/../x.rs` gets a language server although it is outside the project. Edits to it are refused.
- No test uses a credential helper, signing, or SSH.
- A search does not see the unsaved text of a file that was opened under a path with `..`.
- `Cmd-Shift-P` has only been tested in code, not on a Mac.
