# Phase 1 review — tech lead / phase lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0024 to ADR-0028) and phase lead (P1.1 to P1.3 and the requirements), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `8901cf09fdee985ea8e9ec127391dbae4b2c9a51`
- Review scope: the changes `d7d70d1..8901cf0` (`config.rs`, one point of ADR-0024, one of P1.2), and with them all 15 items of the reviews of `b259dd7`, `814a836`, and `d7d70d1`: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5. Of P1-A5 only the session part. What did not change since those reviews was not reviewed again
- Reviewer verdict: **AGREE** for all 15 items

This principal did not write or implement the reviewed work and fills no other slot. This is not an approval of the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-p1-target`. Reproductions and changed code ran in a copy under `mktemp -d` with its own target directory, in release builds, against a real core process over NRPC.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core` | no failure: 84 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| One core with seven broken configuration files, 20 mappings, and three handlers, 34 keys in a row | below |
| The same callbacks with an interval of 100 and of 1,000 instructions | below |
| Two rules broken in the copy, rebuilt each time: the place is not remembered; a new callback does not start with a fresh limit after one was exceeded | two tests of `config.rs` fail each time |
| The rule broken that skips the frames of `GUARDS`, rebuilt | no test fails; N57 |

## The two questions of the author

**Can a later ordinary error get an old place or the text of the limit?** No. `describe` looks at the place only while the limit is used up, and every file and callback starts a new limit before anything of it can fail. The place is written at the only spot where a limit becomes used up. Tried in one core:

- An ordinary error after each of ten exceeded limits always had its own line and text. The limit was reached in a plain loop, a loop that appends, a comparator of `table.sort`, `__tostring` during `print`, `__index`, a function given to `string.gsub`, `pcall`, nested `pcall`, `xpcall`, and before a `__close` that fails.
- While loading, a file with a syntax error, an unknown option, an ordinary error, a memory error, and an unknown event each kept their own report after two files that used up their limit.
- One event with three handlers reported the limit, an ordinary error, and the memory limit, each with its own text.
- The place is the innermost line in the configuration, also when the function is in another file, and never a line of `GUARDS`.

**Does the smaller interval cost anything that matters?** No. A callback that uses its whole limit takes about 18 instead of 11 ms on this machine, 10,000 string operations take 6 to 8 instead of 4.4 ms, and 300 options set in a loop take 1 to 2 ms with both. By proportion a file at its limit of 20,000,000 instructions takes less than 0.1 seconds more. Ordinary configuration is far from that.

## Earlier findings

| Finding | State |
| --- | --- |
| N54 the time limit holds for each file and callback alone | Named in ADR-0024 |
| N55 the interval | Fixed; it is 100, and ADR-0024 says so |
| An exceeded limit was reported without its line | Fixed for files, mappings, and handlers. For the memory limit P1.2 now names the exception |

## Blockers

None.

## Notes

- **N56. The memory limit is not the only error without a line** (P1.2, line 28). `error({})` is reported as `table: 0x…`, and by the rules of Lua `error('text', 0)` has no line either. The writer of the handler asks for that, so nobody is misled about NVide. "An error without a line of its own" would be exact. In a mapping, the memory limit is reported without any hint at the mapping; P1.2 does not cover that.
- **N57. No test notices when the frames of `GUARDS` are not skipped** (`Limit::remember_place`). In the real core `repeat pcall(type) until false` names its line in `init.lua`. Adding this loop to the test would only sometimes catch a mistake, because it depends on where the hook falls. The ledger can name the rule.

## Not checked

- The window itself, Windows and macOS builds, and the CI run.
- I did not read a review of this commit by the other reviewer.

## Verdicts

| # | Item | Verdict | Reason |
| --- | --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **AGREE** | N54 and N55 are settled |
| 2 | ADR-0025 editor protocol | **AGREE** | |
| 3 | ADR-0026 syntax | **AGREE** | |
| 4 | ADR-0027 terminal host | **AGREE** | |
| 5 | ADR-0028 sessions and saving | **AGREE** | |
| 6 | P1.1 modal actions | **AGREE** | |
| 7 | P1.2 autocmds | **AGREE** | N56 |
| 8 | P1.3 dogfood and startup | **AGREE** | |
| 9 | P1-R1, P1-A1 (files) | **AGREE** | |
| 10 | P1-R2, P1-A1 (editing) | **AGREE** | |
| 11 | P1-R3, P1-A2 | **AGREE** | The walkthrough must be repeated for the exit, as the ledger says |
| 12 | P1-R4, P1-A3 (syntax) | **AGREE** | |
| 13 | P1-R5, P1-A3 (Lua) | **AGREE** | N57 |
| 14 | P1-R6, P1-A4 | **AGREE** | |
| 15 | P1-R7, P1-A5 (session part) | **AGREE** | |

These verdicts count only for the reviewed commit.
