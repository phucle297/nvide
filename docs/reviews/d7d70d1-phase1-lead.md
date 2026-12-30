# Phase 1 review — tech lead / phase lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0024 to ADR-0028) and phase lead (P1.1 to P1.3 and the requirements), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `d7d70d1318449e07c66c002d0fd8193041f3ca70`
- Review scope: the changes `814a836..d7d70d1`, and with them all 15 items of the reviews of `b259dd7` and `814a836`: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5. Of P1-A5 only the session part. What did not change since those reviews was not reviewed again
- Reviewer verdict: **AGREE** for all 15 items

This principal did not write or implement the reviewed work and fills no other slot. This is not an approval of the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-p1-target`. Reproductions and changed code ran in a copy under `mktemp -d` with its own target directory, in release builds, against real core processes over NRPC.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core -p nvide-term -p nvide-syntax` | no failure: 84 + 2 + 2 + 11 (core), 6 + 2 (term), and 9 (syntax) passed; 2 navigation tests ignored |
| 15 pieces of Lua, each in a mapping of the real core | below; N55 |
| Broken files and handlers together in the real core | N54 |
| The time limit taken out in the copy, rebuilt | `no_code_escapes_the_instruction_limit` does not end within 55 seconds |
| `__close` allowed in the copy, rebuilt | the same test fails |
| `tools/phase1-dogfood.py` in a scratch repository, with saves by the real core and by others | below |

## Earlier findings

| Finding | State |
| --- | --- |
| B20 saves by NVide counted for others | Fixed. Five saves by the real core, one of them late and one through a link, gave five `nvide` lines and no `other` |
| B21 a loop that appends is not stopped | Fixed. It ends after 1.00 seconds, in a mapping and in `init.lua`, and is reported |
| N50 `__close` | Fixed in `setmetatable`. One that is added later still never ends, as the ADR now says |
| N51 new and returning directories | Fixed as P1.3 describes it: a new directory was found during steady saves elsewhere. One that `git switch` brings back can be missed for up to ten seconds, which is named too |
| N52 the clock | Fixed. 47 ms and one recorded frame of 17 ms leave 36 ms for the terminal |
| N53 small gaps | Fixed. A name that is not UTF-8 is logged and reported, an empty line is skipped, and P1.3 names the Linux side of WSL |

## The two questions of the author

**Is something missed by counting the modification instead of the close?** Nothing that matters. A plain write, a truncation to nothing, a rename by another program, `git checkout`, and `git switch` were all counted, and `touch` was not. A change through a memory map is not seen, but a close after a modification would not see it either, because Linux reports no modification for it. One save can give several lines, which count as one minute. The simpler form is better.

**The time limit as a decision (ADR-0024).** I agree with it. An instruction count alone cannot bound the time, because one instruction can copy megabytes. One second is about a hundred times what the instruction limit allows a callback in ordinary code, so it does not get in the way of normal configuration. It ends as the instruction limit does, so P1.2 needs no new rule. The price is that a very slow machine could end a good handler. That is reported, and `:reload` repeats a file.

## Blockers

None.

## Notes

- **N54. The limit holds for each file and each callback, not for their sum** (`config.rs`, `MAX_TIME`; ADR-0024). The UI waits five seconds for one answer. With one `BufWritePre` handler that appends without end, `:wa` of three files took 3.0 seconds and disabled the handler, as P1.2 says. With two such handlers the answer took more than five seconds. The same happens when six configuration files each have such a loop: the core did not complete its handshake in five seconds. It takes several mistakes at once, and `814a836` was worse, so it does not block. Name it in the ADR, or let one key press and one load share a time.
- **N55. The limits are looked at only every 1,000 instructions** (`config.rs`, `HOOK_INTERVAL`). The ADR says "between Lua instructions", which reads as after each. A loop that sorts 100,000 numbers again and again ended after 3.8 to 4.2 seconds, and a longer list would pass five. With an interval of 100 the same loop ended after 1.15 seconds, and `while true do end` took 9.7 instead of 8.7 ms. That is a change of one number. Otherwise write "every 1,000 instructions" in the ADR.

## P1.3 as evidence for the exit

I would accept both measurements as they are described now. The recorder counts what it does not know against NVide, and its gaps are at most ten seconds long and named. The 14 days and the five cold starts still need a person.

## What I tried and what held

- Lua: appending letters and lines, joining a string of 30 MB, doubling a string inside `pcall`, `string.gsub` on 900 KB, `table.concat`, and `table.insert` at the front all ended after 1.0 to 1.6 seconds with the error of the limit. Ordinary code, a protected metatable, and `setmetatable` with `nil` or a wrong type work as in any Lua, also after `ipairs` was set to `nil`.
- Recorder: names with spaces, a link, and two SIGHUP in a row, which left one stop line.
- Documents: the new sentences of ADR-0024, ADR-0025, P1.2, P1.3, and the ledger match the code, except for the wording in N55.

## Not checked

- The window itself, Windows and macOS builds, and the CI run.
- The cold-start method as a whole, and the 47 ms, which are the author's measurement. Mine was 34 ms.
- I did not read a review of this commit by the other reviewer.

## Verdicts

| # | Item | Verdict | Reason |
| --- | --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **AGREE** | B21 is fixed; N54, N55 |
| 2 | ADR-0025 editor protocol | **AGREE** | |
| 3 | ADR-0026 syntax | **AGREE** | |
| 4 | ADR-0027 terminal host | **AGREE** | |
| 5 | ADR-0028 sessions and saving | **AGREE** | |
| 6 | P1.1 modal actions | **AGREE** | |
| 7 | P1.2 autocmds | **AGREE** | |
| 8 | P1.3 dogfood and startup | **AGREE** | B20 is fixed |
| 9 | P1-R1, P1-A1 (files) | **AGREE** | |
| 10 | P1-R2, P1-A1 (editing) | **AGREE** | |
| 11 | P1-R3, P1-A2 | **AGREE** | The walkthrough must be repeated for the exit, as the ledger says |
| 12 | P1-R4, P1-A3 (syntax) | **AGREE** | |
| 13 | P1-R5, P1-A3 (Lua) | **AGREE** | B21 is fixed; N54, N55 |
| 14 | P1-R6, P1-A4 | **AGREE** | |
| 15 | P1-R7, P1-A5 (session part) | **AGREE** | |

These verdicts count only for the reviewed commit.
