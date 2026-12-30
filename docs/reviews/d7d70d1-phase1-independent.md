# Phase 1 second re-review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `d7d70d1318449e07c66c002d0fd8193041f3ca70` (range `814a836..d7d70d1`)
- Scope: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5. The changes of the range were checked in depth; for the rest the reviews of `b259dd7` and `814a836` stand
- Overall result: **AGREE on 13 items, DISAGREE on P1.2 and P1-R5, because of one blocker (B5).** It is not new in this range; I missed it at both earlier commits

The reviewer did not author or implement any of this and fills no other slot. I read the lead review of `814a836`, which is part of this range, and no lead review of this commit. This review does not approve the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Verdicts

| # | Item | Verdict |
| --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **AGREE** (N16, N17) |
| 2 | ADR-0025 editor protocol | **AGREE** |
| 3 | ADR-0026 syntax | **AGREE** |
| 4 | ADR-0027 terminal host | **AGREE** |
| 5 | ADR-0028 sessions and saving | **AGREE** |
| 6 | P1.1 modal actions | **AGREE** |
| 7 | P1.2 autocmds | **DISAGREE** (B5) |
| 8 | P1.3 dogfood and startup protocol | **AGREE** (B4 fixed) |
| 9 | P1-R1, P1-A1 files | **AGREE** |
| 10 | P1-R2, P1-A1 modal editing | **AGREE** |
| 11 | P1-R3, P1-A2 editor shell | **AGREE** |
| 12 | P1-R4, P1-A3 syntax | **AGREE** |
| 13 | P1-R5, P1-A3 configuration | **DISAGREE** (B5) |
| 14 | P1-R6, P1-A4 terminal | **AGREE** |
| 15 | P1-R7, session part of P1-A5 | **AGREE** |

## Blocker

### B5: an exceeded limit is reported without its source line (items 7, 13)

- **What is claimed:** P1.2 line 28, "an error or an exceeded limit is reported with the event and source line". P1-A3 accepts Lua and autocmd errors when they "follow P1.2".
- **What happens:** the hook in `create_state` (`config.rs`) returns a bare runtime error, so there is no place in the message.
- **Reproduce:** a function on line 2 of `init.lua` with `while true do end`, called by a `BufWritePre` handler and by the file:

  | Code on line 2 | From the file | From the handler |
  | --- | --- | --- |
  | `while true do end` | `instruction or time limit exceeded` | `BufWritePre: instruction or time limit exceeded` |
  | the same inside `pcall` | `nvide:3: instruction or time limit exceeded` | `BufWritePre: nvide:3: instruction or time limit exceeded` |
  | `error('x')` | `init.lua:2: x` | `BufWritePre: init.lua:2: x` |

- **Why it blocks:** the sentence is false for every exceeded instruction or time limit, and the acceptance item refers to it. For a file not even its name is shown, so with several files or handlers the user is not told which one to repair. `nvide:3` names a file that the user does not have. Nothing is lost and the editor goes on.
- **Smallest fix:** in the hook, take the place from `debug.source().short_src` and `debug.current_line()` when the limit is first used up, keep it in `Limit`, and put it before the message in `limit_exceeded`. In a trial of about ten lines every row above named `init.lua:2`, and `config::tests` passed; the `pcall` rows still began with `nvide:3:`, which should go too. Add the place to the assertions of `no_code_escapes_the_instruction_limit`. Changing P1.2 to say that a limit is reported without its line would also make it true, but would leave the user without help.
- **Beside it:** an exceeded memory limit gave `memory error: not enough memory` without a line in my probes. P1.2 should make that exception, or the message should name the file.

## Findings of `814a836`

- **B4 fixed.** Two `:w` through NVide's `Workspace` gave two `nvide` lines and no `other`. `echo >>`, `git checkout`, and `git switch` gave `other`. After a switch that added a directory, one that removed it and brought it back, and a `git mv` of it, NVide's next save there was counted for NVide, each time after waiting 11 seconds.
- **N11 done.** `setmetatable` refuses `__close`. One that is added to the metatable later still runs without end when the function around it loops too, as ADR-0024 now says.
- **N12, N13 done** in ADR-0025 and the ledger. **N15 fixed:** `SIGHUP` left a `stop` line.

## The time limit as a decision

I agree with it. An ordinary loop such as `s = s .. 'x'` is a mistake that the instruction limit let run for many seconds, and in `init.lua` it kept NVide from starting. I had missed that at both earlier commits. One second is far above what a configuration file needs and below the five seconds after which the UI restarts the core. The price is that real time counts, so on a machine that stalls for a second, correct code can be stopped. That is reported, and `:reload` runs the files again.

## Notes

- **N16, the limit is looked at every 1,000 instructions, not after each one.** So many library calls add up between two looks, while ADR-0024 only names the work "inside one library call". Measured in a release build, endless loops in a mapping:

  | Loop | Ended after |
  | --- | --- |
  | `s = s .. 'x'`; `table.insert(t, 1, 0)` | 1.0 s |
  | `gsub` on 60 KB; `table.sort` of 10,000 numbers; `table.concat` of 100,000 | 1.1 to 1.2 s |
  | `..` on a string of 20 to 28 MB | 1.3 to 1.4 s |
  | `gsub` on 1 MB | 2.4 to 2.5 s |
  | `table.sort` of 200,000 numbers; `string.rep` to 30 MB | not within 11 s |

  It does not block: only calls on very large values pass five seconds, the configuration API gives code no file or buffer text to build them from, and the ADR already says that library calls can take long and that the UI then restarts the core. Smallest fix, in the ADR: "The limits are looked at every 1,000 Lua instructions, so long library calls between two looks add up."
- **N17, the second is for each file and each handler, not for a key.** By reading, five slow handlers of one event, or five slow files, take the core past five seconds together. Three errors in a row disable a handler, so it ends. Smallest fix: one sentence in ADR-0024.

## What I ran

Linux x64 (WSL2). Changed code ran in a copy under `mktemp -d` with its own target directory, now removed.

- In the worktree, unmodified: `cargo test --offline --locked` for `nvide-syntax` (9), `nvide-term` (6 and 2), and of `nvide-core` the unit tests (84 and 2), `tests/git.rs` (2), and `tests/lifecycle.rs` (11). All passed.
- 18 pieces of Lua through `Config::call`, in a debug build, ten of them in a release build too.
- The probe and the trial fix of B5, in a debug build.
- The recorder in a scratch repository, as above.
- Broken rules, with Cargo's "Compiling" line seen for each: without the time in the limit, `config::tests` do not end; without `__close` in `setmetatable`, `no_code_escapes_the_instruction_limit` fails; with both in place it passes, in 3.5 seconds of the 12 it allows.

## Not checked

- CI for this commit, `cargo fmt`, Clippy, Rust 1.82, Windows, and macOS.
- The PowerShell clock and its 100 ms, the window itself, and input methods.
- The loops in a real `nvide-core` process.

No tracked file was changed and nothing was committed.
