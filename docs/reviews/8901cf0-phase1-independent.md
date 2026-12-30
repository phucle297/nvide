# Phase 1 third re-review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` (range `d7d70d1..8901cf0`)
- Scope: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5. The changes of the range were checked in depth; for the rest the reviews of `b259dd7`, `814a836`, and `d7d70d1` stand
- Overall result: **AGREE on all 15 items**

The reviewer did not author or implement any of this and fills no other slot. I opened the end of the lead review of `d7d70d1`, which is part of this range, and no lead review of this commit. This review does not approve the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Verdicts

| # | Item | Verdict |
| --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **AGREE** |
| 2 | ADR-0025 editor protocol | **AGREE** |
| 3 | ADR-0026 syntax | **AGREE** |
| 4 | ADR-0027 terminal host | **AGREE** |
| 5 | ADR-0028 sessions and saving | **AGREE** |
| 6 | P1.1 modal actions | **AGREE** |
| 7 | P1.2 autocmds | **AGREE** (B5 fixed; N19) |
| 8 | P1.3 dogfood and startup protocol | **AGREE** |
| 9 | P1-R1, P1-A1 files | **AGREE** |
| 10 | P1-R2, P1-A1 modal editing | **AGREE** |
| 11 | P1-R3, P1-A2 editor shell | **AGREE** |
| 12 | P1-R4, P1-A3 syntax | **AGREE** |
| 13 | P1-R5, P1-A3 configuration | **AGREE** (B5 fixed; N19) |
| 14 | P1-R6, P1-A4 terminal | **AGREE** |
| 15 | P1-R7, session part of P1-A5 | **AGREE** |

## Findings of `d7d70d1`

- **B5 fixed.** An exceeded instruction or time limit was reported as `init.lua:2: …`, and with the event in front from a handler, for a plain loop, inside `pcall`, inside `xpcall`, in a message handler, in a `table.sort` comparison, in `__tostring`, and when the limit ran out inside the replaced `pcall` or `setmetatable`.
- **No old place and no old text.** In the same Lua state I let a limit run out and then raised an ordinary error, from files, handlers, and mappings. Each later error had its own line and text (`config/options.lua:1: attempt to …`, `config/keymaps.lua:1: <name> expected …`, `init.lua:5: plain`). By reading this must be so: every run begins with `Limit::start`, `describe` uses the place only when that run used up its limit, and the hook stores a new place, or an empty one, each time that happens.
- **The memory limit** names the file when a file ran, and has the event but no line in a handler, as P1.2 says.
- **N16 fixed.** Endless loops in a release build now end after 1.0 s (`s .. 'x'`, also on 28 MB), 1.1 s (`gsub` on 1 MB), 1.3 to 1.4 s (`table.sort` of 200,000 numbers), and 1.8 to 1.9 s (`string.rep` to 30 MB). The last two had not ended after 11 s before. A plain loop still takes 8 ms in a callback and 77 ms in a file, which is what the comment in `config.rs` says. ADR-0024 names what is left.
- **N17 done** in ADR-0024.

## Notes

- **N19, a wrong argument to `setmetatable`, or `pcall()` without one, is reported at a place that the user does not have.** `setmetatable(nil, {})` on line 2 of `init.lua` gives `nvide:17: bad argument #1 to 'setmetatable' (table expected, got nil)`, because the replaced function calls the real one. P1.2 says that an error is reported with its source line, and that only the memory limit has none. It does not block: it needs a wrong argument to one of these functions, and the message names the function, the problem, and the event. It came with the fix of B1, and I did not see it then. Smallest fix, tried for `setmetatable`: in `GUARDS`, call the real function through the captured `pcall` and raise its problem with `error(problem, 2)`. That gave `init.lua:2: bad argument #1 to '?' (table expected, got nil)`, and `config::tests` passed.
- **N20** No test notices when `remember_place` stops skipping the frames of the replaced functions (`file != GUARDS_NAME`). It works in my probes. A loop such as `while true do pcall(pcall, pcall, error) end` in the test would cover it, if the limit then runs out inside `pcall`.
- As in any Lua, `error({})` and `error()` have no line, because the code gave none.

## What I ran

Linux x64 (WSL2). Changed code ran in a copy under `mktemp -d` with its own target directory, now removed.

- In the worktree, unmodified: `cargo test --offline --locked` for `nvide-syntax` (9), `nvide-term` (6 and 2), and of `nvide-core` the unit tests (84 and 2), `tests/git.rs` (2), and `tests/lifecycle.rs` (11). All passed.
- 28 pieces of Lua, each from a file, a handler, and a mapping, followed by an ordinary error, in a debug build; six loops in a release build.
- Broken rules, with Cargo's "Compiling" line seen for each: without `remember_place`, two of `config::tests` fail; without the file name before the memory error, one fails; without the skipped frames, none does (N20).

## Not checked

- CI for this commit, `cargo fmt`, Clippy, Rust 1.82, Windows, and macOS.
- The PowerShell clock, the window itself, and input methods.
- The loops in a real `nvide-core` process; they ran through `Config`.

No tracked file was changed and nothing was committed.
