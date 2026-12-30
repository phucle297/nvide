# Background save third re-review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (the change of ADR-0028 and its code) and phase lead (the ledger), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `bb83cb239fabf33d9422f6c6d79f913aabe14afc`
- Review scope: the range `7078aee..bb83cb2`: (1) the change of ADR-0028, (2) the code and tests against it, (3) the changed open points of `docs/evidence/phase-2.md`. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **AGREE** for all three items, with notes N39 and N40

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-save-target`. Reproductions and changed code ran in a copy under `mktemp -d` with its own target directory. The reproductions use the real core, both hosts, a stand-in language server that logs its start and end, and a repository with a `pre-commit` hook that logs. A preloaded library made the first, second, or third rename of the trust list late (3.5 seconds), fail, or both.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 81 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Changed code: `revoked` is ignored; a failed `:trust` ends a withdrawal; a pending `:trust` ends it; `:q!` on the last tab ignores a failure of trust; old messages stay; the wait is six seconds | each caught by one test |
| Changed code: `:q` does not hear a change of trust first | not caught |
| Reproductions in the copy | below |

## Earlier findings

| Finding | State |
| --- | --- |
| **N35** "until NVide ends" | fixed: the message, ADR-0028, and an open point name the core |
| **N36** one withdrawn project | unchanged. The window opens one path per core, so a user cannot reach it. See N40 |
| **N37** five rules without a test | four have one now. That `:q` hears a change of trust first has none. Without it the answer comes one step later and nothing is lost |
| **N38** a damaged list | unchanged, not new |

## `:trust off` while `:trust` is being written

| First change | Then the withdrawal | List at the end | Report |
| --- | --- | --- | --- |
| late, stored | stored | not trusted | "no programs run in …" |
| late, fails | stored | not trusted | same |
| late, stored | fails | trusted | "no programs run here until NVide or its core restarts, but the list … is unchanged" |
| late, stored | late, stored | not trusted | "no programs run in …" |
| late, stored | late, fails | trusted | as for a failure |
| late, fails | fails | not trusted | as for a failure |

In all six cases `:trust off` answered in 2 ms, a second `:trust off` said the same and changed nothing, no server started, and `:commit` was refused before and after the end without running its hook.

- **`:trust`, `:trust off`, `:trust`:** the last word counts. No program runs until the list is stored, then the project is trusted.
- **Leaving:** `:q`, `:qa`, and closing the window are refused while either change is written. They stop once for a failure, also when it is the second change that fails, and then NVide leaves. `:q!` and `:qa!` leave at once, as the message says.
- **A server that is just starting:** `:trust off` 0 to 600 ms after `:trust` left no server process behind.

## Waits

- The product waits two seconds: `:trust`, `:trust off`, and `:wq` on a slow disk took 2.000 to 2.003 seconds in the real core. `cfg!(test)` holds only for the unit tests of the library. The tests in `tests/` run the product.
- No answer took longer than 2.003 seconds. All waits of one request for saves and trust share one deadline, also when the withdrawal starts inside another command. Together with the wait for a session file at the end it can be four seconds, as before (N31). That part is by reading.
- One wait is new, see N39.

## Blockers

None.

## Notes

- **N39** A key or a view that has nothing to do with trust can now wait up to two seconds. When the late `:trust` is done, `hear_trust` (1674) calls `trust(false)`, which waits for the disk until the deadline of the request that happens to hear it. Reproduced: `:trust` and `:trust off` on a slow disk, then typing in insert mode: one key took 2001 ms. Before, only a command that the user gave waited. It happens once per withdrawal, loses nothing, and stays under the five seconds of the UI. Not waiting in this case, as for every other late answer, would remove it.
- **N40** The withdrawal that follows uses the project that is open then, not the one it was given for (`trust`, 1603). Reproduced over IPC: `:trust` and `:trust off` in A on a slow disk, then B is opened. "No programs run in B" is reported, A is stored as trusted, and a server and a hook run in A. This is the family of N36 and cannot be reached from the window today. Fix both together before a running core can change its project.

## Not checked

- A real busy disk, power loss, Windows, and macOS. CI for this commit was still running and is not counted.
- The window itself. That it opens a path only when a core starts is read from `crates/nvide-ui/src/lib.rs`.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| Change of ADR-0028 | **AGREE** | It now names the restart of the core, which is what the code does |
| Code and tests | **AGREE** | Withdrawing trust during `:trust` holds in every case tried, and the new tests catch the broken rules. N39 is a wait, not a loss |
| Ledger | **AGREE** | The new open point is right, also for a directory below a trusted one |

These verdicts count only for the reviewed commit.
