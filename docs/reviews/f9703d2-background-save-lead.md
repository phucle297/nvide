# Background save re-review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (the change of ADR-0028 and its code) and phase lead (the ledger), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `f9703d26642c87c935ce4a958299a70dd90ec411`
- Review scope: the range `6f88d76..f9703d2`: (1) the change of ADR-0028, (2) the code and tests against it, (3) the changed row and open points of `docs/evidence/phase-2.md`. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **DISAGREE** for the change of ADR-0028 and for the code, because of B16. **AGREE** for the ledger

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-save2-target`. Reproductions and changed code ran in a copy under `mktemp -d` with its own target directory. The reproductions use the real core. A preloaded library made the rename or the directory flush take 4 seconds, or made the rename fail with an I/O error after 3 seconds.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 80 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Changed code: two documents may claim one file; no `quiet` list; `:q!` or `:qa!` ignores a failure; withdrawn trust counts until the list is stored | each caught by one test |
| Reproductions in the copy | below |

## Earlier findings

| Finding | State |
| --- | --- |
| **B14** `:q!` discards text after a failure that was not visible | **fixed.** `:q!` and `:qa!`, for a file and a directory, with the failure before each key and before Enter, heard by the key: NVide stayed and named the failure in all 18 trials. For a file also with a view that hears it first: it stayed in all 7 trials where a command was being typed. In the 2 where the failure was shown in normal mode before `:`, it left, which is right. `:e!`, insert mode, a count, `Ctrl-W`, and the palette: the failure is visible when they end. The second `:q!` always leaves |
| **B15** two documents saved to one file | **fixed.** The second `:w c.txt` is refused, also as `link/c.txt` through a linked directory. The file kept the first text. After the save, `:w` is refused because the file exists |
| **N27** time until the core hears of a save | fixed: the open point is right now |
| **N28** `:trust off`, then `:qa` | fixed: `:q`, `:qa`, and closing the window wait. A failure is B16 |
| **N29** a handler that saves loops | fixed: two saves, then rest. See N32 |
| **N30** "still writing" beside "saved" | fixed for saves. See N34 for trust |
| **N31** 4.0 seconds for one answer | not repeated |

## Blockers

### B16. When `:trust off` cannot be stored, programs run again, and the window may never say so

`crates/nvide-core/src/workspace.rs`, `hear_trust` (1640) and `use_trust` (1628). `:trust off` on a slow disk now answers "no programs run here now". When storing fails, `use_trust` reads the old list, trust is back, and language servers start again. The report "trust is unchanged" is given once. If a command is being typed then, the command line covers it and the next key clears it. This is what B14 was for saves, but failures of trust are not kept.

Reproduced with the real core in a trusted directory with a Rust file, with a rename that fails after 3 seconds:

1. `:trust off` shows "no programs run here now, and the slow disk is still writing that".
2. The user types `:`. The view that has "trust is unchanged: Input/output error" is in command mode, so the window shows only `:`.
3. The user types `set wrap` and Enter. The status line has only the answer to that command, then "rust-analyzer is ready". The log shows a second start of the server.

The last thing the user read about trust is that no programs run here. `use_trust` also gives trust back to the Git host, so writes and hooks are allowed again (by reading). `:q` then leaves without a word, and the project is trusted at the next start.

This is new in this range. At `6f88d76` the message said that trust was unchanged until the disk had written it, so a hidden failure left nobody with a wrong belief. ADR-0028 now says that withdrawing trust "stops programs at once", and does not say that they can start again.

Smallest fix: when storing a withdrawal fails, keep the project untrusted until NVide ends or `:trust` is given, and show the failure again once nobody is typing, as for saves. The report should say that the project is trusted again at the next start. In a trial with the first part no second server started, and all 80 library tests passed, so no test covers a withdrawal that fails. ADR-0028 needs one sentence for this case.

## Notes

- **N32** An entry in `quiet` stays when the late save of a handler fails (`after_save`, 1052, and `hear_saves`, 1026). The next save by the user then has no `BufWritePost`. Reproduced: the handler saves again on a slow disk, that save fails, the user types and gives `:w`, which is late too: "saved", but the handler does not run. The save after that runs it. The entry should go when the save fails. No text is lost.
- **N33** `:e link/c.txt` while another document is being saved as the new file `c.txt` still opens a second, empty document, because `load` (723) compares real paths only for files that exist. No text is lost: `:w` there says "changed on disk". The same happens without a slow disk for a new file, so it is not new.
- **N34** Messages about trust are not withdrawn. After a failure the line says "no programs run here now, and the slow disk is still writing that; trust is unchanged: …". After `:qa` and closing the window it says twice that the change is still being written, and then that no programs run.

## What I tried and what held

- **Failures are not kept too long.** After one stop, or once shown in normal mode, `:q!` leaves. A failure can be shown twice, once in insert mode or the palette and once after it, which is harmless.
- **Closing the window** with a failed save, also with `:q` or `:q!` half typed, is refused. The text came back at the next start.
- **Claims** are released after success, and before the directory is flushed. A save after a slow flush worked. A save after a failed one worked too.
- **`:q` during a change of trust** is refused and works as soon as the list is stored. If the disk never answers, `:q!` leaves.
- **Waits:** no answer took longer than about 2.0 seconds.

## Not checked

- A real busy disk, power loss, Windows, and macOS. CI for this commit was still running and is not counted.
- The window itself. What it shows is read from `status_line` in `crates/nvide-ui/src/lib.rs`.
- A Git write after a withdrawal that failed.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| Change of ADR-0028 | **DISAGREE** | B16: it says that withdrawing trust stops programs at once, but not that a failure lets them run again |
| Code and tests | **DISAGREE** | B16 |
| Ledger | **AGREE** | The changed row and the open points are right. B16 needs a test in that row, or an open point |

These verdicts count only for the reviewed commit.
