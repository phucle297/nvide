# Phase 2 evidence ledger

Status: OPEN — IMPLEMENTATION STARTED

Prepared-by principals: `agent:claude-code`

On 2026-12-28 the project owner directed implementation to start before the Phase 1 exit gates close. Phase 1 stays open. No reviewer has judged anything here.

| Requirement | Evidence | Commit | CI run | Reviewer |
| --- | --- | --- | --- | --- |
| `P2-R1` | [`host.rs`](../../crates/nvide-lang/tests/host.rs) runs the host against a server process that crashes, hangs, sends garbage, and never starts, and checks the text it knows after a restart. [`language.rs`](../../crates/nvide-core/tests/language.rs) does the same through a core and kills the host. `questions_get_one_answer_or_a_reason` covers cancellation. Contract: [ADR-0031](../adr/ADR-0031-phase-2-language-host.md) | `f47d9f4` | [52246177529](https://github.com/phucle297/nvide/actions/runs/52246177529) | PENDING |
| `P2-R2` | The same tests, `edits_fit_together_or_are_refused`, `suggestions_that_make_sense_are_kept`, and `late_diagnostics_land_in_the_current_text` in [`language.rs`](../../crates/nvide-core/src/language.rs). Tried by hand with `rust-analyzer` 0.3.3162 and `typescript-language-server` 5; the pinned fixtures of P2.1 are missing. | `f47d9f4` | [52246177529](https://github.com/phucle297/nvide/actions/runs/52246177529) | PENDING |
| `P2-R4`, `P2-E3` | [`repository.rs`](../../crates/nvide-git/tests/repository.rs) reads repositories that the Git command line made; `a_repository_runs_no_program_before_it_is_trusted` covers untrusted reads. [`git.rs`](../../crates/nvide-core/tests/git.rs) runs a core and its host. Hunks, lines, files, hooks, commit, push, pull, a rejected push, and conflicts are covered with real repositories. Contract: [ADR-0032](../adr/ADR-0032-phase-2-git-host.md) | PENDING | PENDING | PENDING |
| `P2-R5`, `P2-E4` | [`nvide-search`](../../crates/nvide-search/src/lib.rs) tests: ignore files, links, binary and unreadable files, order, limit, and cancellation. `a_project_search_lists_places_and_opens_them` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs). Contract: [ADR-0030](../adr/ADR-0030-phase-2-project-search.md) | `d6e8f9f` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | PENDING |
| `P2-R6`, `P2-E4` | `samples_match_their_golden_styles` and the Rust and Lua goldens in [`nvide-syntax`](../../crates/nvide-syntax/src/lib.rs) | `72b597a` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | PENDING |
| `P2-R7`, `P2-E5` | `no_answered_key_is_lost_whenever_the_core_is_killed` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) kills a real core 12 times during and after requests; without the log it fails. `a_log_gives_back_every_whole_record_and_no_damage_goes_unnoticed` in [`session.rs`](../../crates/nvide-core/src/session.rs) cuts and changes the log at every byte. `any_keys_leave_a_view_that_fits_and_text_that_undoes` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs) recovers after random keys. Contract: [ADR-0029](../adr/ADR-0029-phase-2-recovery-log.md) | `c7c997b` | [52232841533](https://github.com/phucle297/nvide/actions/runs/52232841533) | PENDING |
