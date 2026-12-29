# Phase 2 second review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Phase lead (P2.1, P2.2, exit evidence) and tech lead (ADR-0029 to ADR-0032), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `99f5f0b7f3934da31a8080bb4d0d2d5cb35af9e1`
- Review scope: the range `1173c29..99f5f0b` as new code, the findings of [the first review](1173c29-phase2-lead.md), and ADR-0029, ADR-0030, ADR-0031, ADR-0032, P2.1, P2.2, P2-E1 to P2-E5 at this commit
- Reviewer verdict: **DISAGREE** for ADR-0031, ADR-0032, P2-E1, and P2-E3. **AGREE** for the rest.

This principal did not write or implement the reviewed change and fills no other slot. This is not an approval of the Phase 2 exit. Phase 1 being open is an accepted owner exception and not a reason here.

## Commands and results

Linux x64 (WSL2), Git 2.53.0. Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-p2-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-lang -p nvide-git -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-git` | 2 + 6 passed |
| `cargo test --offline --locked -p nvide-lang` | 6 passed; the program with the host tests passed |
| `cargo test --offline --locked -p nvide-search` | 9 passed |
| `cargo test --offline --locked -p nvide-syntax` | 8 passed |
| `cargo test --offline --locked -p nvide-core` | 63 + 2 + 2 + 10 passed; `language` passed; 2 navigation tests ignored |
| Reproductions in the copy | below |

## Earlier blockers

| Finding | State | What I ran |
| --- | --- | --- |
| B1 Markdown stops the core | Fixed | The 35 KB file and 20 other hostile files up to 3.9 MB in all languages, with a release build of the real core. No request failed and no core ended. The slowest answer took 262 ms, and most took about 55 ms |
| B2 edits outside the project | Fixed | `..`, a link to a file, a link to a directory, and a link to nothing are all refused |
| B3 handler between check and edits | Fixed | The same rename and handler now give `let new = 1;` |
| B4 stale answers | Fixed | The old answer is dropped with "the text changed meanwhile", and the cursor stays |
| B5 programs after `:trust off` | Fixed | A commit that ran and a second one that waited: no filter ran afterwards, and the second one was refused |
| B6 another repository | **Fixed for the environment, open for `core.worktree`** | `GIT_DIR`, `GIT_INDEX_FILE`, and `GIT_CONFIG_PARAMETERS` no longer matter. See B7 |

Earlier notes: N1, N2, and N6 are fixed. N3 and N4 are now described in ADR-0032. N7 and N9 are recorded as open points. N10 is mostly done, see N14. N5 is not solved, see N12.

## Blockers

### B7. Git writes still reach another repository through `core.worktree` (ADR-0032, P2-E3)

`crates/nvide-git/src/write.rs:117-122`. `git` runs in the directory of the files, and searches for a repository again from there. With `core.worktree` this is not always the repository that `gix` found.

Reproduction with the real core and host: `p` has `core.worktree` set to the directory of `q`, which has its own `.git`. I opened and trusted `p` only. `:git` showed the change of `p`. `s` changed the index of `q`. `:commit from p` made a commit in `q` and ran the `pre-commit` hook of `q`. Nothing changed in `p`.

This is the remaining part of B6: a write and a hook in a repository that is neither shown nor trusted. ADR-0032 now says that "reads and writes go to the one the project is in", which is not true here. The configuration is unusual, but the result is a commit in the wrong repository. When the other directory has no repository, `git` fails there although the command line works in `p`; I checked this with `git` alone.

Writes must name the repository that was found, not only the directory of its files.

### B8. A wrong error stays on an open file after its server ended (ADR-0031, P2-R3, P2-E1)

`crates/nvide-lang/src/server.rs:858` and `crates/nvide-core/src/language.rs:391`.

ADR-0031 now says that the host takes back the diagnostics of a server that ended, because the next one says nothing about a file that became fine meanwhile. The host sends an empty list for version 0. For an open document `Sent::mark` ignores every version before the first one it knows, so the marks stay. Only the list of files that are not open is cleared.

Reproduction with the real core and host, and a small server that reports an error for the text `bad` and otherwise says nothing about files that it never complained about:

1. The error is shown. Without a crash it goes away with the text.
2. I killed the server and changed the text to `ad` while it was away.
3. The new server was ready and had nothing to say. Five seconds later the line was still marked, and the status line still said "this is bad". Another edit did not remove it.

The marks also stay when the server is off for good; I checked this with the events of the host in a unit test. I did not check how the real `rust-analyzer` behaves after a restart, but the case is the one that the ADR gives as its reason.

The marks were ignored in the same way before this range, and I missed it in the first review. `a_server_that_ends_takes_back_only_its_own_problems` checks what the host sends and not what the core does with it.

## Notes

- **N12** A project opened through a link: a server that names the real path is no longer "outside the project", but a rename of an open file is refused as "not what the server saw", because the core knows it under the path with the link. It is safe, but rename does not work there. Reproduced with the edits given directly.
- **N13** The thread that parses has no limit. A 2 MB TypeScript file of `a<` took 1.4 GB of memory, and another file got its colors only after more than 2 seconds. Typing is not held up. The design is from Phase 1.
- **N14** The new tables of the exit gates name tests that are newer than every commit and CI run in the ledger. They need the CI run of the final commit. "No reviewer has judged anything here" is no longer true.

## What I looked for and did not find

- **Trust flag:** the request that waits is limited again when it is sent. A write that already runs goes on, as ADR-0032 says.
- **Dropped answers:** the version is read after the text of the question is sent, so a question does not cancel itself. Saving does not count as a change.
- **Order of handlers:** when a check fails, nothing is changed and opened files are closed again. A handler that changes text now works on the text after the edits.
- **Temporary files:** a new name is tried only when the old one exists, and the file must still be new, so a link cannot be followed.
- **Host that is off:** `:trust off` and `:trust` start it again.
- **Colors:** a parse that was stopped is not continued with other text.

ADR-0026, ADR-0031, and ADR-0032 say what the code does, except for the sentences named in B7 and B8.

## Not checked

- The navigation tests, because the pinned servers are not installed here. The change to `expected.txt` only adds expected lines. The last green run I was told of is for `98aefdc`; the CI run of this commit is not evidence yet, and P2-E2 depends on it.
- Windows and macOS, power loss, credential helpers, signing, SSH, and the window.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| ADR-0029 | **AGREE** | |
| ADR-0030 | **AGREE** | |
| ADR-0031 | **DISAGREE** | B8 |
| ADR-0032 | **DISAGREE** | B7 |
| P2.1 | **AGREE** | Not run here |
| P2.2 | **AGREE** | |
| P2-E1 | **DISAGREE** | B8 |
| P2-E2 | **AGREE** | Only with a green `navigation` job for this commit |
| P2-E3 | **DISAGREE** | B7 |
| P2-E4 | **AGREE** | N13 |
| P2-E5 | **AGREE** | The two old timeouts have no proven cause |

These verdicts count only for the reviewed commit.
