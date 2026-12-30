# Phase 1 evidence ledger

Status: OPEN — IMPLEMENTATION REVIEWED, DOGFOOD AND COLD-START EVIDENCE PENDING

Prepared-by principals: `agent:claude-code`

This ledger maps P1-E1 to what can be run. It does not claim the Phase 1 exit. On 2026-12-30 both reviewers judged every row with a commit at `8901cf0`, AGREE: [lead](../reviews/8901cf0-phase1-lead.md), [independent](../reviews/8901cf0-phase1-independent.md). Every test passed there in run [52711930090](https://github.com/phucle297/nvide/actions/runs/52711930090).

Every test below runs on Windows x64, macOS arm64, macOS x64, and Linux x64 in [`ci.yml`](../../.github/workflows/ci.yml) with:

```bash
cargo test --workspace --all-targets --all-features --locked
```

| Requirement | Evidence | Commit | CI run | Reviewer |
| --- | --- | --- | --- | --- |
| `P1-R1`, `P1-A1` | `document::tests::*` in [`document.rs`](../../crates/nvide-core/src/document.rs): dirty transitions, `a_failed_save_stays_dirty_and_leaves_the_file`, `an_external_change_is_never_overwritten_silently`. `a_file_is_opened_typed_into_and_saved_over_nrpc` in [`lifecycle.rs`](../../crates/nvide-core/tests/lifecycle.rs) | `6c5ef98`, `8606f3e` | [51764827521](https://github.com/phucle297/nvide/actions/runs/51764827521) | AGREE, both |
| `P1-R2`, `P1-A1` | `editor::tests::*` in [`editor.rs`](../../crates/nvide-core/src/editor.rs), including `many_cursors_edit_in_one_undo_node` and `commands_and_unsupported_keys`. `composed_text_shows_at_the_caret_before_it_is_typed` in [`nvide-ui`](../../crates/nvide-ui/src/lib.rs). Unsupported list: [P1.1](../phase-1/P1.1-modal-actions.md) | `4f17cc8`, `8606f3e` | [51764827521](https://github.com/phucle297/nvide/actions/runs/51764827521) | AGREE, both |
| `P1-R3`, `P1-A2` | `layout::tests::*`, `explorer::tests::*`, and the split, tab, and explorer tests in [`workspace.rs`](../../crates/nvide-core/src/workspace.rs); walkthrough below | `7dbe1e3` | [51764827994](https://github.com/phucle297/nvide/actions/runs/51764827994) | AGREE, both |
| `P1-R4`, `P1-A3` | [`nvide-syntax`](../../crates/nvide-syntax/src/lib.rs): golden Rust and Lua styles, `a_late_result_for_old_text_is_discarded`, `incremental_parses_equal_full_parses` | `c37556a` | [51765831052](https://github.com/phucle297/nvide/actions/runs/51765831052) | AGREE, both |
| `P1-R5`, `P1-A3` | `config::tests::*` in [`config.rs`](../../crates/nvide-core/src/config.rs), including `no_code_escapes_the_instruction_limit`, and `the_user_configuration_is_loaded_and_its_errors_are_shown` | `c6bb479` | [51766802831](https://github.com/phucle297/nvide/actions/runs/51766802831) | AGREE, both |
| `P1-R6`, `P1-A4` | [`nvide-term`](../../crates/nvide-term/src/screen.rs) golden screens and the real shell in [`host.rs`](../../crates/nvide-term/tests/host.rs); `losing_the_terminal_host_leaves_the_editor_usable` kills the host from inside | `04b5c03` | [51769056870](https://github.com/phucle297/nvide/actions/runs/51769056870) | AGREE, both |
| `P1-R7`, `P1-A5` | `session::tests::*` in [`session.rs`](../../crates/nvide-core/src/session.rs); the session and autosave tests in `workspace.rs`; `a_killed_core_gives_unsaved_text_back` | `34bdaee`, `7438c79` | [51772096598](https://github.com/phucle297/nvide/actions/runs/51772096598) | AGREE, both |
| `P1-A5` dogfood | [P1.3](../phase-1/P1.3-dogfood-startup.md) needs 14 days of use by a person | — | — | NOT STARTED |
| `P1-A5` cold start | P1.3 needs five cold launches on the reference laptop | — | — | NOT STARTED |

## Walkthrough

Run on 2026-12-25 with a release build of `34bdaee` in a Linux container with a virtual display and software rendering:

1. `nvide .` in a copy of this repository shows the explorer.
2. Open `layout.rs`, `:vs` `session.rs`, search, `:sp`, type in one split and see it in the other.
3. `:w`, move to another window, `:qa`.
4. `nvide .` again shows the same three windows, scroll positions, and focus.
5. `Ctrl-T` opens a shell in the project directory.
6. After `kill -9` of `nvide-core`, the UI reports the loss, restarts the core within five seconds, and shows the unsaved text. After `kill -9` of both, the next start shows it too.

The same day, with fcitx5 and Unikey (Telex) on X11: Vietnamese text was typed, searched, saved, and sent to the terminal, while `dd`, `yyp`, and `:w` kept their meaning. Input methods on Windows, macOS, and Wayland have not been tried.

A stress run in the same setting typed 2,500 keys at 4 ms each, changed the file behind an autosave, resized the window from 60×40 to 1200×900, and wrote 30 MB to the terminal. The UI stayed near 140 MB. Before the renderer uploaded once per frame, the same typing took it to 1.8 GB for 400 keys.

On 2026-12-28, 900,000 random keys were pressed in 6,000 sequences without a crash, a view that does not fit, or text that does not undo; CI repeats 20 of them. The app was shown at screen scales 1, 2, and 3 with a file of 6,617 different characters. Moving a window between screens with different scales has not been tried.

## Diagnostic startup times

Not P1.3 evidence: warm launches, a container on WSL2, software rendering, and polling of screenshots. From process creation until text was visible for `crates/nvide-ui/src/lib.rs`: 227, 197, 195, 219, and 192 ms.

## Open points for reviewers

- The P0-E6 frame-rate evidence was produced before the renderer drew several panes and colors. It has not been measured again.
- Phase 2 changed code that these rows name: files are saved on another thread, and the session is one file (ADR-0028, ADR-0029). The tests named above still pass; the commits and CI runs in the table are those of the first version.
- The walkthrough above is of the first version. It must be repeated on the commit that closes Phase 1.
- One key request with 10,000 characters takes 0.3 s and one with 100,000 over 5 s. The UI cannot send one today, because it has no paste.
- The session does not keep which directories of the explorer were open.
- These rules have no test: a mapping starts no other one and does not apply in the explorer; only consecutive errors disable a handler; the cap on counts; the count of `PageUp`; `End` ends an undo node; cursors at one place merge; a late color result for the file's old language is dropped; the parser frees a closed document; the place of an exceeded limit is never inside the replaced `pcall`, `xpcall`, or `setmetatable`.
- A wrong argument to `setmetatable`, or `pcall` without one, is reported at `nvide:<line>` instead of the user's line.
- Opening a file still reads on the thread that answers, so a read that blocks, as on a dead network drive, makes the UI restart the core.
