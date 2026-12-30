# Phase 1 review — independent reviewer

- Reviewer principal: `agent:claude-code/phase2-independent-review`
- Role: independent reviewer slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `b259dd71f3219e46372292417da14b69d8da5c68`
- Scope: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5, against the code as it is now with Phase 2 in it
- Overall result: **AGREE on 10 items, DISAGREE on 5, because of three blockers.** B1 is a fault in the code; B2 and B3 can be fixed in a document.

The reviewer did not author or implement any of this and fills no other slot. `b259dd7-phase1-lead.md` is not mine and was not read. As agreed for the split of effort, I went deepest into P1.1, P1.2, ADR-0024, and ADR-0026. The protocol, the terminal host, and layout got a shorter look. This review does not approve the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Verdicts

| # | Item | Verdict |
| --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **DISAGREE** (B1) |
| 2 | ADR-0025 editor protocol | **AGREE** (N8) |
| 3 | ADR-0026 syntax | **AGREE** (N6) |
| 4 | ADR-0027 terminal host | **AGREE** |
| 5 | ADR-0028 sessions and saving | **AGREE** (N7) |
| 6 | P1.1 modal actions | **DISAGREE** (B2) |
| 7 | P1.2 autocmds | **DISAGREE** (B1) |
| 8 | P1.3 dogfood and startup protocol | **DISAGREE** (B3) |
| 9 | P1-R1, P1-A1 files | **AGREE** |
| 10 | P1-R2, P1-A1 modal editing | **AGREE**, if B2 is fixed in the document |
| 11 | P1-R3, P1-A2 editor shell | **AGREE** |
| 12 | P1-R4, P1-A3 syntax | **AGREE** (N6) |
| 13 | P1-R5, P1-A3 configuration | **DISAGREE** (B1) |
| 14 | P1-R6, P1-A4 terminal | **AGREE** |
| 15 | P1-R7, session part of P1-A5 | **AGREE** |

## Blockers

### B1: Lua code can run without end (items 1, 7, 13)

- **What is claimed:** ADR-0024 line 21, "Each load and each callback has an instruction limit … Exceeding one is an ordinary reported error", and "The limits bound the cost of a callback on the core thread". P1.2 line 28, "an exceeded instruction limit is reported".
- **What happens:** the hook (`config.rs`, `create_state`) raises a normal Lua error, which `pcall` catches. The loop around `pcall` then goes on, because the hook raises its next error only 1,000 instructions later, inside the next `pcall`.
- **Reproduce:** `nvide.keymap.set('n', 'Q', function() repeat until pcall(function() while true do end end) end)`. With a real `nvide-core`, `Q` got no answer in five seconds, neither did a heartbeat, and the process still used a whole CPU ten seconds later. In `init.lua` such a loop does not end either; I stopped after ten seconds.
- **Also without end:** a loop in a `__gc` function, which the hook does not interrupt (stopped after ten seconds), and `xpcall` with a message handler that loops (stopped after about 40 seconds). `pcall` once is enough to go on after the limit: `print(pcall(function() while true do end end)) print('goes on')` prints both.
- **Why it blocks:** the UI restarts a silent core, which loads the same configuration. When the loop is in a file, that repeats until the restarts are used up. "Repeat until it works" is a plausible mistake, not only an attack.
- **Smallest fix:** once the budget is used up, let no Lua code catch it: wrap `pcall` and `xpcall` so that they raise again when nothing is left, and refuse `__gc` in `setmetatable`. Add a test for each. The limitation the ADR names, one long call inside the Lua library, should say that many such calls add up: a loop of `table.sort` did not end in ten seconds either.

### B2: `D` ignores its count (item 6)

- **Where:** P1.1 line 42 says that `d{motion}`, `dd`, and `D` take a count. `editor.rs:1230` calls `to_line_end(None)`, so the count is lost without a message.
- **Reproduce:** `l2D` on `abc`, `def`, `ghi` leaves `a`, `def`, `ghi`, the same as `lD`. `C` in line 43 has the same claim and the same code (`editor.rs:1234`).
- **Why it blocks:** the gate for P1.1 asks for the behavior of counts, and this table is where a user looks it up.
- **Smallest fix:** give `D` and `C` their own rows with count "no". Doing what Vim does would be new behavior.

### B3: P1.3 does not say how to take either measurement (item 8)

- **Startup:** line 15 defines the interval, "process creation to the present of the first frame that shows file text and accepts input", but names no tool or command. Nothing in the repository records it. `tools/phase0-presentmon.ps1` captures only the `clear` and `edit` benchmarks, and PresentMon alone does not tell which present shows the text. The ledger's diagnostic numbers came from polling screenshots. Two people would measure different things against a limit of 500 ms.
- **Coding time:** line 22 counts "minutes in which a tracked file was saved, recorded per editor". A saved file does not show which editor saved it, and no way to record it is given. The configuration cannot do it, because it has no file access. The plan requires "coding-time capture" in this document. Files that an agent writes in this repository are not mentioned either.
- **Smallest fix:** for the startup, name the tool, its version, and how the first frame with text is found; a screen recording at a known rate with the process start in the picture would do. For the coding time, name the record, for example one line for each hour with the editor and the minutes, or a script that looks at the tracked files once a minute while the user notes the editor; and say that saves by agents do not count.
- **Sound as it is:** the laptop, the definition of cold, five samples without discarding one, the pass rules, and that only a person can do it.

## Notes

- **N1, P1.1: cursors that overlap do not always merge.** Line 55 says that they do. Only cursors at the same position merge (`editor.rs`, `merge_cursors`). On `ab ab x`, `<C-n><C-n>lll` keeps two selections that share text. `d` removes their union once, but `P` puts the shared part twice. After `<C-n><C-n><Esc>`, `yyp` puts the one line twice, and so does `ddp`. Fix: take each range once in `operate`, or say "cursors at the same place merge".
- **N2, P1.1, line 11: an unlisted key is not always reported.** In the explorer `q`, `x`, and `:` do nothing and say nothing, and by reading, unhandled keys on the command line do the same. A count before `i`, `o`, or `$` is dropped silently. `Delete` in a visual mode deletes but is in no table. `cw` on a blank deletes only the blanks, while `ce` also takes the next word. Every key in the unsupported list that has one character was tried in normal mode: each shows `Unsupported:` and changes nothing.
- **N3, P1.2: rules that are missing.** `BufWritePost` waits until nobody types, and a handler that saves again gets no second event when that save is late (ADR-0028); the contract should refer to that. A reload raises `BufClose` for the old number and `BufOpen` with a new `buf`. A pattern on an event without a path never matches.
- **N4, P1.2 and `workspace.rs`, `may_continue`: a refused save can go through.** Events after the 64th of one key press are dropped, and a dropped `BufWritePre` cannot refuse. With 70 changed files and a handler that always returns `false`, `:wa` saved 6 of them. The message says that autocmds raise each other without end, which is not the case. The document states the limit, so this is a note, but not saving would be the safe side.
- **N5, P1.2: `return false, {}` does not cancel.** The second value cannot become a string, so the whole answer counts as an error and the file is saved. A number is accepted.
- **N6, ADR-0026: two faults in the code.**
  - `:w s.rs` on a file `s.lua` keeps the Lua colors until the next edit. `Highlighter::request` compares only the version, not the language. The test for file names covers only a change to a name without colors.
  - By reading, the parser thread keeps the text and tree of every document it ever saw (`parse_jobs`, `last`). `forget` does not reach it, and each reload has a new number. A long session with many files or reloads grows. The two weeks of use would show it.
- **N7, ADR-0028, lines 43 and 45: out of date.** "A core crash costs about a second of typing, and no save path changes" and "the whole snapshot is written each time" are no longer true. The decision above them says so and points to ADR-0029, and the error is on the careful side, so this does not block. The rule about snapshots in the third point should say that all of it is replaced, not "this rule".
- **N8, ADR-0025: out of date.** A connector now advertises 1.3 to 1.0. A `KeyRequest` can carry several characters, for example from an input method. The view also has the command line and the position of the cursor. ADR-0031 and ADR-0032 extend it, so a pointer to them is enough.
- **N9, `docs/plan/README.md` line 6** says that Phase 1 is in progress and does not mention Phase 2.
- **N10: rules without a test.** Each was removed alone, the rebuild was checked, and all unit tests passed:
  - the instruction limit of a mapped function, and that of a handler; only the limit of a file has a test
  - the limit of 64 events, and `BufClose`
  - that only consecutive errors disable a handler
  - that a mapping does not start another one, and that mappings do not apply in the explorer
  - the cap on counts, the count of `PageUp`, and that `End` ends an undo node
  - that cursors at one place merge, and that a style wins over none for the same node
  The first of these belongs to the fix of B1. The ledger row for P1-R5 names `config::tests::*` without this limit.

## Commands and results

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core -p nvide-syntax -p nvide-term -p nvide-buffer --no-fail-fast` | all passed; 2 tests are ignored by design |
| Probes of about 45 key sequences, 49 single keys in normal mode, and 34 in visual mode | as described in B2, N1, and N2 |
| Probes of the Lua state, of event order, nesting, and limits, and of the real core | as described in B1 and N3 to N5 |

These changes were made alone, and a test that the ledger names, or one beside it, failed for each:

| Item | Change |
| --- | --- |
| P1-R1 | A changed file is overwritten without asking |
| P1-R2 | An insert session is not one undo node; an arrow does not end it; counts do not multiply; a search is never exact |
| P1-R3 | Tabs do not wrap; closing asks although another window shows the file |
| P1-R4 | A late result for old text is used; the old tree is not told of the edit |
| P1-R5 | `config/options.lua` loads before `init.lua`; binary chunks load; a handler with three errors goes on; every event can cancel; a mapping takes the key of an operator; the depth limit is gone; `ModeChanged` is not raised |
| P1-R6 | The core does not notice that it lost the terminal host |
| P1-R7 | Restored text takes the file on the disk as its origin; a file that is gone comes back empty; autosave runs in insert mode |

What else matches: the absent libraries and functions, the options and their ranges, the load order, the time when `nvide.cmd` and `print` take effect, handlers in the order of registration with nested events after them, the reason of a cancelled save, the 8 ms, 50 ms, and 4 MiB of ADR-0026, its rule about dependencies, and by reading the one second, the 10,000 lines, and the closed clipboard of ADR-0027. For sessions, damage, and late saves I rely also on my earlier reviews of ADR-0028 and ADR-0029.

## Not checked

- CI for this commit, `cargo fmt`, Clippy, Rust 1.82, Windows, and macOS.
- The real window, input methods, and the walkthrough in the ledger.
- The terminal host beyond its tests, one break, and reading.
- How much memory N6 takes.

This artifact fills only the independent reviewer slot and does not approve the Phase 1 exit.
