# Phase 1 re-review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `814a8363e36d2217ef44b6243d28671df5c8ef03` (range `b259dd7..814a836`)
- Scope: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5. The changes of the range were checked in depth; for the rest the review of `b259dd7` stands
- Overall result: **AGREE on 14 items, DISAGREE on P1.3, because of one blocker (B4)**

The reviewer did not author or implement any of this and fills no other slot. While preparing this review I opened `b259dd7-phase1-lead.md`, the other reviewer's review of the earlier commit, which is part of this range. The coordinator had already passed on its blockers. I have seen no lead review of `814a836`. This review does not approve the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Verdicts

| # | Item | Verdict |
| --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **AGREE** (B1 fixed; N11) |
| 2 | ADR-0025 editor protocol | **AGREE** (N12) |
| 3 | ADR-0026 syntax | **AGREE** (N13) |
| 4 | ADR-0027 terminal host | **AGREE** |
| 5 | ADR-0028 sessions and saving | **AGREE** |
| 6 | P1.1 modal actions | **AGREE** (B2 fixed) |
| 7 | P1.2 autocmds | **AGREE** (N14) |
| 8 | P1.3 dogfood and startup protocol | **DISAGREE** (B4) |
| 9 | P1-R1, P1-A1 files | **AGREE** |
| 10 | P1-R2, P1-A1 modal editing | **AGREE** |
| 11 | P1-R3, P1-A2 editor shell | **AGREE** |
| 12 | P1-R4, P1-A3 syntax | **AGREE** |
| 13 | P1-R5, P1-A3 configuration | **AGREE** (N11) |
| 14 | P1-R6, P1-A4 terminal | **AGREE** |
| 15 | P1-R7, session part of P1-A5 | **AGREE** |

Two items that I had passed at `b259dd7` were wrong there. The combining marks were a real gap in P1-R6 and in the bound that ADR-0025 states, and "without losing state" in ADR-0025 was false. I missed both. Both are fixed here.

## Blocker

### B4: the recorder counts every NVide save against NVide too (item 8)

- **Where:** `tools/phase1-dogfood.py`, the watch on `CLOSE_WRITE`; `docs/phase-1/P1.3-dogfood-startup.md`, "It recognizes NVide by the temporary file it renames".
- **What happens:** before a save, `Replacement::write` (`crates/nvide-core/src/document.rs`) opens the target for writing, to check that it may be written, and closes it without a change. Linux reports that as `IN_CLOSE_WRITE`, and the script logs `other`. The rename is then logged as `nvide`.
- **Reproduce:** run `record` in a small Git repository and save a tracked file only with NVide's own code (`:e`, `iy`, `Esc`, `:w` through `Workspace`). Two saves, and nothing else running, gave `other`, `nvide`, `other`, `nvide`, and `report` said "nvide 1, other 1, share 50%".
- **Why it blocks:** every minute with a save of an existing file by NVide also counts for "everything else". The share cannot pass 50% except through new files, and one minute of anything else puts it below the limit. Fourteen days of work would fail whatever the person does, and the log cannot be repaired by the rule for struck lines without striking half of it. Simulated saves do not show this, because they only rename.
- **Smallest fix:** watch `IN_MODIFY` (`0x2`) instead of `IN_CLOSE_WRITE` (`0x8`). With that one change the same two saves gave two `nvide` lines and no `other`, and an `echo >>` to another file was still `other`. Then try it once with a real NVide.

## Findings of `b259dd7`

- **B1 fixed.** `pcall` and `xpcall` raise the limit again, `__gc` is refused, and a message handler does not run after the limit. See N11 for one contrived way that is left.
- **B2 fixed.** `D` and `C` have rows with count "no", which is what `editor.rs` does.
- **B3 fixed in kind.** Each measurement has a method and kept files. The start method is sound by reading; the coding-time method has B4.
- **N1, N2, N3, N7, N8, N9** are in the documents, and the new sentences that I compared match the code. **N4, N5, N6** are fixed. **N10** is partly tested and otherwise named in the ledger.

## Notes

- **N11, a `__close` function can still run without end.** `function f() local x <close> = setmetatable({}, { __close = f }) while true do end end`, called from a mapping, had not ended after 50 seconds, with one CPU busy and 9.5 MB of memory. Each error of the limit closes `x`, which calls `f`, which makes the next `x`. A `pcall` around it changes nothing. I do not block on it: it takes a function that is its own closer and also loops, ADR-0024 says that the limits are against mistakes and not hostile code, and I found no ordinary mistake that does it (the same function without the loop, or with an error in place of the loop, ends). Smallest fix: one sentence in ADR-0024 that names it. Refusing `__close` in `setmetatable`, as for `__gc`, is not enough, because Lua also finds one that is added to the metatable later.
- **N12** ADR-0025 says that view messages are bounded by the window. The command line in the view is not cut; by reading, it is as long as what the user typed.
- **N13** Two parts of the N6 fix have no test that notices their loss: that a result in the old language is not accepted, and that the parser drops the tree of a closed document. The ledger does not name them. Both are right by reading.
- **N14** With any `BufWritePre` handler, also one whose pattern matches none of the files, `:wa` with 70 changed files saves 64 and refuses 6. The message names them, and a second `:wa` saves them. This is safe and as P1.2 says, but the user has to do it twice.
- **N15** Closing the recorder's terminal ends it without a `stop` line, because only `Ctrl-C` is handled (by reading).

## What I ran

Linux x64 (WSL2). Changed code ran in a copy under `mktemp -d` with its own target directory, now removed.

- In the worktree, unmodified: `cargo test --offline --locked` for `nvide-syntax` (9), `nvide-term` (6 and 2), and of `nvide-core` the unit tests (84 and 2), `tests/git.rs` (2), and `tests/lifecycle.rs` (11). All passed. `tests/language.rs` belongs to Phase 2 and is not counted.
- **Ways around the limit that ended with an error or did no harm:** `__tostring` that loops or fails, in an error value and in `print`; `__close` of a generic `for`; `pcall` as `__call`; `pcall` inside a `table.sort` comparison and around `string.gsub` with a function; `pcall` that calls itself (1.8 seconds, debug build); an `xpcall` handler that loops or fails; catching the memory error in a loop; `__gc` added to a metatable after its use. `coroutine` and `debug` are absent.
- **Ordinary use of the replaced functions:** error values keep their identity, `nil` results keep their number, `pcall()` without arguments and `xpcall` without a handler give an error as before in kind.

Rules that I broke, one or a few at a time, with Cargo's "Compiling" line seen for each:

| Broken rule | Noticed by a test |
| --- | --- |
| `pcall` raises the limit again | yes, the test does not end |
| `xpcall` raises the limit again | yes |
| a message handler does not run after the limit | yes, the test does not end |
| `__gc` is refused | yes |
| a dropped `BufWritePre` refuses the save | yes |
| the status message is cut | yes |
| a link to nothing is refused | yes |
| eight marks on one cell | yes |
| a new language asks for a new parse | yes |
| a closed document reaches the parser | yes |
| a result in the old language is not accepted | no (N13) |
| the parser drops a closed document | no (N13) |

## Not checked

- CI for this commit, `cargo fmt`, Clippy, Rust 1.82, Windows, and macOS.
- The PowerShell method of P1.3, the window itself, input methods, and shaping time with eight marks on every cell.
- N11 in a real `nvide-core` process; it was run through `Config::call`, which the core uses on its main thread.

No tracked file was changed and nothing was committed.
