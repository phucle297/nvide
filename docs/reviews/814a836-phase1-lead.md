# Phase 1 review — tech lead / phase lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0024 to ADR-0028) and phase lead (P1.1 to P1.3 and the requirements), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `814a8363e36d2217ef44b6243d28671df5c8ef03`
- Review scope: the changes `b259dd7..814a836`, and with them all 15 items of the review of `b259dd7`: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5. Of P1-A5 only the session part. What did not change since `b259dd7` was not reviewed again, except for the limits of configuration code
- Reviewer verdict: **AGREE** for 12 of 15 items. **DISAGREE** for ADR-0024 and P1-R5 (B21), and P1.3 (B20)

This principal did not write or implement the reviewed work and fills no other slot. This is not an approval of the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-p1f-target`. Reproductions and changed code ran in a copy under `mktemp -d` with its own target directory, against real core processes over NRPC.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core -p nvide-term -p nvide-syntax` | no failure: 84 + 2 + 2 + 11 (core), 6 + 2 (term), and 9 (syntax) passed; 2 navigation tests ignored |
| Seven rules broken one at a time in the copy; Cargo compiled the crate each time | The test for each noticed: those for the link to nothing, the dropped `BufWritePre`, the bound of the message, the marks of a cell, and the language of a request fail. Without the check in `pcall` or in the message handler of `xpcall`, `no_code_escapes_the_instruction_limit` does not end |
| `tools/phase1-dogfood.py` in a scratch repository, with saves by the real core and by others | B20, N51, N53 |
| 30 pieces of Lua in the real core, seven of them in a release build | B21, N50 |
| The clock loop of P1.3 in Windows PowerShell 5.1, on its own process | runs; N52 |

## Earlier findings

| Finding | State |
| --- | --- |
| B17 many marks on one cell | Fixed. Shaping 60 lines with 200 cells of eight marks each takes 14 ms (release) |
| B18 a UI that starts again | Fixed. The new text matches the code |
| B19 P1.3 names no method | Methods and kept files are named. The recorder does not work with real saves: B20 |
| N41, N43, N46, N47, N48, N49 | Fixed or named in the documents |
| N42 link to nothing | Fixed; `:w` and `:w!` both refuse, and the link stays |
| N44, N45 | Fixed with tests |
| Independent reviewer: Lua without end | The three reported forms are fixed: `pcall`, `xpcall`, and `__gc`. An ordinary loop still is not stopped: B21 |
| Independent reviewer: `D` and `C` | Fixed. `l2D` and `l2C` act on one line, as P1.1 now says |
| Independent reviewer: dropped `BufWritePre` | Fixed, by its test, which fails when the refusal is taken out. In the real core a second value that is a number is shown, and one that is no text still cancels |

I judged these findings from the review of `b259dd7`. I did not read the independent review of this commit.

## Blockers

### B20. The recorder counts every save by NVide for the other editors too

`tools/phase1-dogfood.py:64`, `crates/nvide-core/src/document.rs:387`. Concerns P1.3.

Before a save, `Replacement::write` opens the target for writing, only to see whether it may, and closes it. Linux reports `IN_CLOSE_WRITE` for that although nothing was written. The recorder takes it for a save by something else.

Reproduced with the real core, three times `:w` on a tracked file while the recorder ran, and no other program:

```text
2026-12-30T14:54 start
2026-12-30T14:54 other a.txt
2026-12-30T14:54 nvide a.txt
2026-12-30T14:54 other a.txt
2026-12-30T14:54 nvide a.txt
2026-12-30T14:54 other a.txt
2026-12-30T14:54 nvide a.txt
2026-12-30T14:54 stop
week from 2026-12-30: nvide 1, other 1, share 50%
```

So a person who uses nothing but NVide gets 50%, and one minute with `git switch` or another editor makes the week fail. The error is on the strict side, but the log is the evidence for the exit, and it says something false. P1.3 says that the recorder "recognizes NVide by the temporary file it renames". Striking those lines by hand from the log would touch every minute of two weeks.

Smallest fix: watch `IN_MODIFY` too, and count `IN_CLOSE_WRITE` only for a file that was modified since its last count. In a trial the same three saves gave three `nvide` lines and no `other`, while a plain write and a rename by another program were still counted. The tool needs one test or a recorded run with the real core.

### B21. An ordinary endless loop is not stopped by the instruction limit

`docs/adr/ADR-0024-phase-1-lua-configuration.md:21`, `crates/nvide-core/src/config.rs` (the hook in `create_state`). Concerns ADR-0024 and P1-R5 with P1-A3.

The limit counts instructions, but a single instruction can copy a string of any length. This loop has no `pcall` and calls no library:

```lua
local s = ''
while true do s = s .. 'x' end
```

- In a mapping, a release build gave no answer within the five seconds after which the UI kills the core. Left alone, it ended after 8 to 9 seconds.
- In `init.lua`, where the limit is ten times higher, the core had used 56 seconds of CPU time without completing the handshake when I stopped it. By reading, the UI then restarts the core three times and reports "Core disabled". Nothing says that the configuration is the reason.
- `while true do table.insert(t, 1, 0) end` and a loop of `table.sort` on 1,000 numbers also passed five seconds.

The ADR says that exceeding a limit is a reported error, and that the limits guard against mistakes in the user's own files. A loop that appends and never ends is such a mistake. The exception that it names is the work inside one library call. `..` is not a library call, and it does not say that many short operations add up. P1-A3 asks that errors in configuration do not take the editor down.

I agreed to this item at `b259dd7` and missed it. The code there is the same.

Smallest fix: let the hook also use up the budget when the running file or callback has taken longer than a fixed time, for example one second. In a trial with a few lines in the hook, five loops of this kind ended after 1.00 to 1.05 seconds with the ordinary error. Then the ADR only has to name one long call, as it does today. Changing only the ADR would make its text true, but would leave NVide unable to start for such a file.

## Notes

- **N50. `__close` after the limit is not counted** (`config.rs`, `GUARDS`). `local x <close> = setmetatable({}, { __close = function() while true do end end }) while true do end` never ends: it still used a whole CPU after 46 seconds. After an ordinary error, or without one, the same `__close` is stopped, so it takes two endless loops at once. That is hostile code rather than a mistake, which the ADR excludes, so it does not block. But the test is named `no_code_escapes_the_instruction_limit`, and the time limit of B21 does not help either, because the hook does not run there. Refuse `__close` like `__gc`, and name it in the ADR.
- **N51. The recorder misses saves in new and returning directories** (`phase1-dogfood.py`, `select` with 30 seconds). It looks for directories and tracked files again only after 30 seconds without any event. After `git switch` removed a directory and brought it back, a save in it was not recorded. After 38 more seconds with one save each second elsewhere it still was not. Nothing in the log shows the gap. Look again after a fixed time, and at once when a watched directory goes away.
- **N52. 50 ms do not cover the clock** (P1.3, Startup). In Windows PowerShell 5.1 the values were 14 ms apart on average and up to 34 ms, because `Sleep(5)` waits for the system's timer. With one recorded frame of 17 ms that is 51 ms before the terminal's own delay, and a machine just after its start is slower. A sample can be too low by some milliseconds. Add 100 ms, or call a sample near 500 ms undecided.
- **N53. Small gaps of the recorder.** A tracked name that is not UTF-8 ends it with an error when that file is saved; this repository has none. An empty line in a struck copy ends `report` with an error. P1.3 says that WSL is included, but only the tool says that the checkout must be on the Linux side.

## Is P1.3 evidence that I would accept for the exit?

With B20 fixed, yes for the coding time: the log is kept whole, everything unknown counts against NVide, and struck lines need a reason. N51 should be fixed first, because it can hide the minutes of either side. For the cold start, yes when each sample stays clear of the limit by more than the error of N52.

## What I tried and what held

- Lua: loops around `pcall` nested three deep, around `string.gsub` and `table.sort` with functions that never end, in `__index` and `__tostring`, and message handlers that raise errors all ended in about 20 ms with the error of the limit. `__gc` added to a metatable after `setmetatable`, or to the one of strings, never ran. Error objects, `nil` results, and 200,000 results pass through `pcall` unchanged.
- Recorder: a plain write, a rename by another program, `git switch`, names with spaces, a start in a subdirectory, and a killed recorder were logged as the tool says.

## Not checked

- The window itself, Windows and macOS builds, and the CI run. The cold-start method was not carried out; only its clock loop ran.
- What the UI shows after the restarts of B21 is from reading `RestartBudget` in `crates/nvide-ui/src/lib.rs`.
- That a renamed file gets new colors at once was checked only by its unit test, not in a window.

## Verdicts

| # | Item | Verdict | Reason |
| --- | --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **DISAGREE** | B21; N50 |
| 2 | ADR-0025 editor protocol | **AGREE** | B17 and B18 are fixed |
| 3 | ADR-0026 syntax | **AGREE** | |
| 4 | ADR-0027 terminal host | **AGREE** | |
| 5 | ADR-0028 sessions and saving | **AGREE** | |
| 6 | P1.1 modal actions | **AGREE** | |
| 7 | P1.2 autocmds | **AGREE** | What it says of an exceeded limit holds; B21 is about the limit |
| 8 | P1.3 dogfood and startup | **DISAGREE** | B20; N51, N52, N53 |
| 9 | P1-R1, P1-A1 (files) | **AGREE** | |
| 10 | P1-R2, P1-A1 (editing) | **AGREE** | |
| 11 | P1-R3, P1-A2 | **AGREE** | The walkthrough must be repeated for the exit, as the ledger says |
| 12 | P1-R4, P1-A3 (syntax) | **AGREE** | |
| 13 | P1-R5, P1-A3 (Lua) | **DISAGREE** | B21 |
| 14 | P1-R6, P1-A4 | **AGREE** | B17 is fixed |
| 15 | P1-R7, P1-A5 (session part) | **AGREE** | |

These verdicts count only for the reviewed commit.
