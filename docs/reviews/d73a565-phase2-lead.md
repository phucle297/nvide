# Phase 2 third review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Phase lead (P2.1, P2.2, exit evidence) and tech lead (ADR-0029 to ADR-0032), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e`
- Review scope: the range `99f5f0b..d73a565` as new code, the findings of [the second review](99f5f0b-phase2-lead.md), and ADR-0029, ADR-0030, ADR-0031, ADR-0032, P2.1, P2.2, P2-E1 to P2-E5 at this commit
- Reviewer verdict: **AGREE** for all eleven items. P2.1 and P2-E2 need a green `navigation` job for this commit.

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-p2b-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-lang -p nvide-git -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-git` | 2 + 7 passed |
| `cargo test --offline --locked -p nvide-lang` | 6 passed |
| `cargo test --offline --locked -p nvide-search` | 9 passed |
| `cargo test --offline --locked -p nvide-syntax` | 8 passed |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 64 + 2 + 2 + 10 passed; `language` ran without an error; 2 navigation tests ignored |
| The `lifecycle` test program, 8 more times | 10 passed each time |
| Reproductions in the copy | below |

## Earlier blockers

| Finding | State | What I ran |
| --- | --- | --- |
| B7 `core.worktree` leads to another repository | Fixed | The same `p` and `q` with the real core and host. `s`, `:commit`, `:push`, and `:pull` are all refused with "the files of this repository are in another place; use Git there". The hook of `q` did not run, and its index and history did not change |
| B8 a wrong error stays after its server ended | Fixed | The same server and steps with the real core and host. The mark goes when the server ends and stays away when the text was fixed meanwhile. It comes back when the text is bad again, and also when the text was bad all the time and the next server reports it. When the server is off for good, no mark is left |

## Ways around the B7 check

I called `stage` and `commit` of the host on real repositories.

- **Not refused, and the commit is in the right repository:** a normal repository, a directory below it, a submodule and the project around it, a linked worktree, a worktree of a bare repository, a separate Git directory, a `.git` that is a link, a project behind a link, `core.worktree` in the configuration of one worktree, and a `core.worktree` that names the usual place.
- **Refused, and nothing changed in the other repository:** `core.worktree` to a directory without a repository, and to another repository below the project. For the second I tried SHA-256, reftable, a format extension, a linked worktree of a third repository, a bare layout, a `HEAD` that is a link, and a `.git` without its optional directories.
- **When `gix` cannot open what it finds, the write is refused,** so a format that only `git` knows does not open a way.
- **A race** remains between the check and the start of `git`. It needs a program that changes the configuration of a trusted repository at that moment, and such a program can run code there anyway.

## The text on busy disks

ADR-0028 and the ledger say what they should. The ledger separates what was measured from the explanation and says that the explanation is not proven. "No text was lost in those runs as far as the tests got" is a limited claim. I did not repeat the measurement of 7.8 seconds, because I was asked not to load the disk.

I tested the consequence instead: a real core whose `rename` calls take 8 seconds.

- A key was answered in 2 ms while renames were slow, because the log does not need one.
- The next view stored the snapshot and got no answer within 5 seconds.
- I killed the core during that rename. A new core, still with slow renames, did not answer in time either.
- With a normal disk again, the next core restored all answered text.

So a busy disk can cost a restart, but it cost no answered edit. That is acceptable for P2-E5, which asks for no loss of acknowledged edits.

## Notes

- **N15** The ledger does not say what the user sees. The UI restarts a core that is silent for five seconds, at most 3 times in 60 seconds (`crates/nvide-ui/src/lib.rs:24-25`). A disk that stays slow over several restarts can therefore end in "Core disabled: restart budget exhausted" until the window has passed. I read this in the code and did not run the window. The text stays on the disk.
- N12, N13, and the path with `..` are now open points in the ledger, and the text matches what I saw. N14 stays open until the CI rows are filled in.

I found no new blocker in the range. The longer waits in `git.rs` keep what the test checks. The new test for hostile text checks answers of the workspace, not only of the parser. ADR-0031 and ADR-0032 say what the code does.

## Not checked

- The navigation tests, because the pinned servers are not installed here. CI for this commit was still running and is not counted.
- Windows and macOS, power loss, credential helpers, signing, SSH, a repository that belongs to another user, and the window.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| ADR-0029 | **AGREE** | |
| ADR-0030 | **AGREE** | |
| ADR-0031 | **AGREE** | B8 is fixed |
| ADR-0032 | **AGREE** | B7 is fixed |
| P2.1 | **AGREE** | Only with a green `navigation` job for this commit |
| P2.2 | **AGREE** | |
| P2-E1 | **AGREE** | B8 is fixed |
| P2-E2 | **AGREE** | Only with a green `navigation` job for this commit |
| P2-E3 | **AGREE** | B7 is fixed |
| P2-E4 | **AGREE** | N13 is an open point |
| P2-E5 | **AGREE** | The cause of the timeouts is not proven; N15 |

These verdicts count only for the reviewed commit.
