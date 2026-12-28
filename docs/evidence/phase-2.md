# Phase 2 evidence ledger

Status: OPEN — IMPLEMENTATION STARTED

Prepared-by principals: `agent:claude-code`

On 2026-12-28 the project owner directed implementation to start before the Phase 1 exit gates close. Phase 1 stays open. No reviewer has judged anything here.

| Requirement | Evidence | Commit | CI run | Reviewer |
| --- | --- | --- | --- | --- |
| `P2-R1` (part) | [`host.rs`](../../crates/nvide-lang/tests/host.rs) runs the host against a server process that crashes, hangs, sends garbage, and never starts, and checks the text it knows after a restart. The host process, cancellation, and the P2-R2 features are missing. Contract: [ADR-0031](../adr/ADR-0031-phase-2-language-host.md) | PENDING | PENDING | PENDING |
| `P2-R5`, `P2-E4` | [`nvide-search`](../../crates/nvide-search/src/lib.rs) tests: ignore files, links, binary and unreadable files, order, limit, and cancellation. `a_project_search_lists_places_and_opens_them` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs). Contract: [ADR-0030](../adr/ADR-0030-phase-2-project-search.md) | PENDING | PENDING | PENDING |
| `P2-R6`, `P2-E4` | `samples_match_their_golden_styles` and the Rust and Lua goldens in [`nvide-syntax`](../../crates/nvide-syntax/src/lib.rs) | PENDING | PENDING | PENDING |
| `P2-R7`, `P2-E5` | `no_answered_key_is_lost_whenever_the_core_is_killed` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) kills a real core 12 times during and after requests; without the log it fails. `a_log_gives_back_every_whole_record_and_no_damage_goes_unnoticed` in [`session.rs`](../../crates/nvide-core/src/session.rs) cuts and changes the log at every byte. `any_keys_leave_a_view_that_fits_and_text_that_undoes` in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs) recovers after random keys. Contract: [ADR-0029](../adr/ADR-0029-phase-2-recovery-log.md) | PENDING | PENDING | PENDING |
