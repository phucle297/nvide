# Background save second re-review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (the change of ADR-0028 and its code) and phase lead (the ledger), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `7078aee180c17757803fda11528673d30a88dbc0`
- Review scope: the range `f9703d2..7078aee`: (1) the change of ADR-0028, (2) the code and tests against it, (3) the changed row and open points of `docs/evidence/phase-2.md`. ADR-0028 as a whole is an unreviewed Phase 1 document and is not judged here
- Reviewer verdict: **AGREE** for all three items, with notes N35 to N38

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-save-target`. Reproductions and changed code ran in a copy under `mktemp -d` with its own target directory. The reproductions use the real core, its language host and its Git host, with a stand-in language server that logs its start and end, and a repository whose `pre-commit` hook writes to a log. A preloaded library made the rename of the list take 4 seconds, fail after 3 seconds, or fail at once.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-core -p nvide-git -p nvide-lang -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 81 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| Changed code: a `quiet` entry stays; a failure of trust is not kept; a failure forgets the withdrawal | each caught by one test |
| Changed code, five more rules of trust | **not caught**, see N37 |
| Reproductions in the copy | below |

## Earlier findings

| Finding | State |
| --- | --- |
| **B16** programs run again after a failed `:trust off` | **fixed**, see below |
| **N32** the `quiet` entry | fixed: it goes when the save fails, and a test covers it |
| **N33** a second document for a new file through a link | unchanged, not new, no text lost |
| **N34** old messages about trust | fixed: they go when the answer comes. Closing the window twice still says the same sentence twice until then |

### B16

| Case | Server | `:commit` | Report |
| --- | --- | --- | --- |
| Rename fails after 3 seconds, heard while `:`, `:q`, `:q!`, or `:qa!` is typed, or in normal mode | stopped at once, no second start | refused, hook did not run | visible after Enter. `:q`, `:q!`, and `:qa!` stop once for it |
| Rename fails at once | same | same | at once |
| The lock cannot be opened | same | same | at once, with the reason |
| The list is damaged | same | same | at once, with the reason |
| `:trust off` below a trusted directory | same | same | names the directory above |

After the failure, typing and `:w` started no server, and `:q` left at the next try. `:trust` that failed too gave nothing back. `:trust` that succeeded started one server, and the commit ran with its hook.

## Blockers

None.

## Notes

- **N35** "No programs run here until NVide ends" is not true when only the core ends. `withdrawn` lives in the core, and the window starts a new core after a crash or a hang (`RestartRequired` in `crates/nvide-ui/src/lib.rs`). Reproduced on the core side: `:trust off` fails, the core is killed, a new core opens the same directory. The server starts without a question, and a commit runs its hook. The same follows for a withdrawal that is still being written. This is not a blocker, because it needs a second fault, the message says that the list is unchanged, and the window says "Core restarted". But ADR-0028 and the message promise more than the code does. I recommend to say "until NVide or its core restarts" in both, or to add an open point to the ledger.
- **N36** `withdrawn` holds one project, and `:trust` in any project clears it (`trust`, 1603, and `report_trust`, 1668). Reproduced over IPC: `:trust off` fails in A, B is opened, `:trust` succeeds or `:trust off` is given in B, A is opened again. A server starts in A and a commit runs its hook. If nothing is done in B, A stays untrusted. The window opens a path only when a core starts, so a user cannot get there today. It becomes a real fault as soon as a running NVide can change its project. A set of paths, from which `:trust` removes only its own, is enough.
- **N37** These rules hold in the trials or by reading, but no test fails without them: a failed `:trust` does not end a withdrawal; a pending `:trust` does not end it either; `:q` hears a change of trust first; `:q!` on the last tab stops for a failure of trust; old messages are withdrawn. The first two matter most, because without them programs run again. One more step in `withdrawn_trust_stays_away_when_it_cannot_be_stored`, `:trust` before the blockers are removed, covers the first.
- **N38** When the list is damaged, `:trust off` and `:trust` both fail until the file is repaired by hand, and the message does not name the file. Not new, and nothing runs meanwhile.

## What I tried and what held

- **`:q` is not stopped for ever.** Each failure stopped it once. A pending change stops `:q`, `:qa`, and closing the window until the answer comes, and `:q!` and `:qa!` are named as the way out.
- **`:q` is not stopped for a wrong reason.** On the last tab all failures count, on another tab only those of its document. A failure of trust is then shown after the tab is closed. The second part is by reading.
- **Messages:** none was withdrawn while it was true. They go only when the answer has come, and the result replaces them. A save and a change of trust that were late together were both reported.
- **`:trust` during a pending `:trust off`** is refused with the reason.
- **Waits:** no answer took longer than about 2.0 seconds.

## Not checked

- A real busy disk, power loss, Windows, and macOS. CI for this commit was still running and is not counted.
- The window itself. Its restart of the core and its status line are read from `crates/nvide-ui/src/lib.rs`.
- The new open point about file systems that ignore case. It agrees with how `Claim::new` compares names.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| Change of ADR-0028 | **AGREE** | It now says what a failure does. N35: "until NVide ends" should name the core |
| Code and tests | **AGREE** | B16 is fixed for servers and Git writes. N36 cannot be reached from the window. N37 names missing tests |
| Ledger | **AGREE** | The new test is in the row, and the open points are right. N35 and N37 belong there if they are not fixed |

These verdicts count only for the reviewed commit.
