# Phase 2 review — phase lead / tech lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Phase lead (P2.1, P2.2, exit evidence) and tech lead (ADR-0029 to ADR-0032), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-29`
- Reviewed commit: `1173c298e4ee0f396de1abc746e8d6ee5eba1ae5`
- Review scope: ADR-0029, ADR-0030, ADR-0031, ADR-0032, P2.1, P2.2, P2-E1 to P2-E5, and the code behind them (product range `5d92926..1173c29`)
- Reviewer verdict: **DISAGREE** for ADR-0031, ADR-0032, P2-E1, P2-E3, and P2-E4. **AGREE** for the rest.

This principal did not write or implement the reviewed change and fills no other slot. It did not use the review of the other slot. This is not an approval of the Phase 2 exit. Phase 1 is still open, which the owner accepted as an exception; it is not a reason for any verdict here.

## Method

I read AGENTS.md, the plan, ADR-0023, ADR-0026, ADR-0029 to ADR-0032, P2.1, P2.2, the evidence ledger, and the related parts of the Architecture. I read the code of `nvide-core` (session, document, workspace, language, git, diff, trust, host, palette, places, completion), `nvide-lang`, `nvide-git`, `nvide-search`, and the relevant parts of `nvide-syntax`, `nvide-ipc`, and `nvide-buffer`.

I wrote reproductions in a copy of the reviewed tree under `mktemp -d`, with its own target directory. No tracked file was changed.

## Commands and results

`CARGO_TARGET_DIR=$HOME/.cache/nvide-aisf-target`, Linux x64 (WSL2), Git 2.53.0.

| Command | Result |
| --- | --- |
| `cargo build --offline --locked -p nvide-lang -p nvide-git -p nvide-term` | pass |
| `cargo test --offline --locked -p nvide-git` | 2 + 6 passed |
| `cargo test --offline --locked -p nvide-lang` | 6 passed, and the tests of the host passed |
| `cargo test --offline --locked -p nvide-search` | 8 passed |
| `cargo test --offline --locked -p nvide-syntax` | 7 passed |
| `cargo test --offline --locked -p nvide-core` | 60 + 2 + 1 + 10 passed, `language` passed, 2 navigation tests ignored |
| Reproductions in the copy | results are with each finding |

## Blockers

### B1. A Markdown file can stop the core for good (P2-R6, P2-E4)

`crates/nvide-syntax/src/lib.rs:248` (`inline_trees`), called by `styles` at line 311, from `crates/nvide-core/src/workspace.rs:2062`.

The inline grammar of Markdown is parsed inside `styles`, on the thread of the core, for the whole paragraph, without a limit, and again for each view. ADR-0026 and the Architecture put parsing on a background thread, and ADR-0026 says that typing never waits longer than its limit of 8 ms.

Reproduction with a release build of the real core: a project with a `README.md` that is a heading and one paragraph of `**a *b ` 5,000 times (35 KB).

- The first view after opening it did not come within the 5 seconds of the client.
- I killed the core and started it on the same state directory twice. The session opened the file again, and the first view timed out both times. A user cannot leave this state in NVide.
- `*a ` with 200 KB also timed out. In a unit test of `nvide-syntax`, whose threads have small stacks, the same input ended the process with a stack overflow. I did not see that in a real core.
- Ordinary prose is slow too: a paragraph of 2 MB costs 1.0 s for each view, and one of 200 KB costs 0.1 s.

The user only has to open the file; trust is not needed. The golden tests use small samples and cannot see this.

### B2. Changes from a language server are applied outside the project (ADR-0031)

`crates/nvide-core/src/workspace.rs:1524`, `crates/nvide-lang/src/text.rs:104`.

ADR-0031 refuses edits that leave the workspace. `check_file` only compares the beginning of the path. `from_uri` keeps `..`, and links are not resolved.

Reproduction: a rename with a change for `proj/../secret.txt` was accepted ("1 changes"), and `:wa` wrote `new` to `secret.txt` outside the project. A link `proj/link.txt` to a file outside had the same result.

### B3. A rename can be applied to text that was not checked (ADR-0031)

`crates/nvide-core/src/workspace.rs:1459`. `apply_files` checks versions and lengths, then runs the `BufOpen` handlers at line 1488, and then applies the edits without a new check. A handler works on the focused file, which can be a part of the same rename.

Reproduction: `a.txt` is focused, and the rename also opens `b.txt`. The configuration has `nvide.autocmd('BufOpen', function(e) nvide.cmd('%s/tab/    /g') end, { pattern = 'b.*' })`. The text `let old = 1;` became `letnewd = 1;`. The message was "2 changes in 2 files; :wa saves them".

### B4. Stale answers are accepted (ADR-0031, P2-R3, P2-E1)

ADR-0031 says that an answer names its version and that the core drops answers when the document has another one. Only `Edits` and `Diagnostics` have a version. `Places`, `Text`, and `Completions` have none in the schema, and `Servers::answered` (`crates/nvide-core/src/language.rs:246`) only compares the number of the question. The host compares `changes` for edits and completions, but not for definitions, references, and hover (`crates/nvide-lang/src/server.rs:419`).

A key cancels a question, but text also changes without a key: autosave runs `BufWritePre` handlers, and a pull reads files again.

Reproduction: `gd` was asked for version 2. Autosave then ran a handler that made version 3. The answer for version 2 was accepted and moved the cursor.

The ledger lists only late diagnostics for "stale results", so this case has no evidence.

### B5. A program of the project runs after `:trust off` (ADR-0016, ADR-0032, P2-E3)

`crates/nvide-core/src/git.rs:165` reads again with `self.trusted`, which is what the last request said. `Workspace::trust` (`crates/nvide-core/src/workspace.rs:1342`) stops the language servers and does not tell `Git`. Requests that already wait behind a long write also keep `trusted: true`.

Reproduction with a real core and host: `:commit x` with a hook that takes 2 seconds, then `:trust off`, which answered "no programs run in …". After the commit ended, `filter.f.clean` of the repository ran.

ADR-0032 says that every request tells whether the project is trusted. Here a request that was made after the withdrawal says the wrong thing.

### B6. Git writes can go to another repository than the one that is shown (ADR-0032, P2-E3)

`crates/nvide-git/src/write.rs:116`. Reads find the repository from the directory. Writes run `git` with the whole environment, and `git` obeys `GIT_DIR`, `GIT_WORK_TREE`, and `GIT_INDEX_FILE`.

Reproduction: a core with `GIT_DIR` set to the repository `q` opened and trusted project `p`. `:git` listed the change of `p`. `s` staged a file in the index of `q`, which was never trusted, and `p` stayed as it was. The next `:commit` would use `q` and its hooks; I did not run that.

This needs such an environment. Git makes one itself: in a linked worktree `git commit` gives its editor `GIT_DIR` and `GIT_INDEX_FILE`, which I checked.

## Notes

- **N1** `workspace.rs:1536`: a file that is open but not known to a server is compared only by its length. With `ab old` in the editor and `old ab` on the disk, a rename produced `newold`. Such files are over 4 MiB or open under another name, so this is rare.
- **N2** `crates/nvide-core/src/language.rs:328`: after the language host is off, `sync` fills `sent` again. `gd` then shows "asking the language server" and never ends. Reproduced with a host that does not exist.
- **N3** A trusted directory inside a repository runs the hooks of the repository above it, and `:commit` takes the whole index. Reproduced. ADR-0031 says that trust covers the directory and what is below it. ADR-0032 should say which directory counts.
- **N4** ADR-0032 says that a patch that no longer fits is refused. `git apply` also searches other lines. When another program had changed the index, a hunk for the second of two equal functions was staged into the first one. Only the index is affected.
- **N5** A project that is opened through a link: the host uses its current directory, which has no links, as the root, and the documents keep the path with the link. Changes for the real path are then "outside the project". Found by reading, not run.
- **N6** `document.rs:309`: the temporary file has the process number in its name and must be new. A core that is killed while it writes leaves the file, and a later core with the same number, which is common in containers, cannot write that file. It says so. Found by reading.
- **N7** `nvide-search/src/lib.rs:224`: unsaved text is found by the exact path. A file opened as `src/../a.rs` is searched as it is on the disk. Found by reading.
- **N8** Files of 300 KB with only `[` (JSON) or `(` (Rust) also stopped the answers of the core for over 5 seconds. I did not look for the cause. It should be checked with B1.
- **N9** The two timeouts of `no_answered_key_is_lost_whenever_the_core_is_killed` that the ledger reports have no proven cause. The test passed in my run.
- **N10** The ledger has no command, environment, or date for each entry, and does not name `P2-A1` to `P2-A5`. The plan asks for these before the exit.
- **N11** The Architecture lists symbols in the palette. P2.2 leaves them out because the plan excludes workspace symbols. I accept that for Phase 2.

## What held

- **Recovery:** every path that changes text goes through `protect` before the answer. The snapshot is written before the log is emptied, and a log names its snapshot. Failed writes lead to a new snapshot or a message. Damaged logs and sessions are kept. I found no way to lose an acknowledged edit when a process ends.
- **Untrusted reads:** `status` and both kinds of `diff` ran nothing in ten repositories that I made: `filter.*.clean`, `filter.*.process`, an included file, `[filter.f]`, upper case, repeated sections, `config.worktree`, `core.fsmonitor`, diff drivers, and a submodule with its own filter.
- **Search:** it is bounded, can be stopped, and does not follow links.

## Not checked

- The navigation tests, because the pinned servers are not installed here. I read the fixtures, the harness, and the CI job, and rely on the reported green run 52447786806 on `98aefdc`. The commits after it change only documents.
- That CI run itself, because I did not use the network.
- Windows and macOS, power loss, credential helpers, signing, and SSH.
- The window. The UI was read only for its time limits.

## Verdicts

| Item | Verdict | Reason |
| --- | --- | --- |
| ADR-0029 | **AGREE** | N6, N9 |
| ADR-0030 | **AGREE** | N7 |
| ADR-0031 | **DISAGREE** | B2, B3, B4 |
| ADR-0032 | **DISAGREE** | B5, B6 |
| P2.1 | **AGREE** | Not run here |
| P2.2 | **AGREE** | N11 |
| P2-E1 | **DISAGREE** | B4: stale answers are not rejected |
| P2-E2 | **AGREE** | Rests on the reported CI run |
| P2-E3 | **DISAGREE** | B5, B6 |
| P2-E4 | **DISAGREE** | B1 |
| P2-E5 | **AGREE** | N9; no Windows test kills the language or Git host |

These verdicts count only for the reviewed commit. The items with DISAGREE need a new review after a fix.
