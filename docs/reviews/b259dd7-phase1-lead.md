# Phase 1 review — tech lead / phase lead slot

- Reviewer principal: `agent:claude-code/phase2-lead-review`
- Role: Tech lead (ADR-0024 to ADR-0028) and phase lead (P1.1 to P1.3 and the requirements), this slot only
- Author/implementer principal: `agent:claude-code`
- UTC date: `2026-12-30`
- Reviewed commit: `b259dd71f3219e46372292417da14b69d8da5c68`
- Review scope: ADR-0024 to ADR-0028, P1.1 to P1.3, and P1-R1 to P1-R7 with P1-A1 to P1-A5, against the code of this commit with Phase 2 in it and against `docs/evidence/phase-1.md`. Of P1-A5 only the session part. Of P1.3 only whether it can be carried out
- Reviewer verdict: **AGREE** for 12 of 15 items. **DISAGREE** for ADR-0025 (B17, B18), P1.3 (B19), and P1-R6 (B17)

This principal did not write or implement the reviewed work and fills no other slot. This is not an approval of the Phase 1 exit: the 14 days of use and the five cold starts have not been done.

## Commands and results

Linux x64 (WSL2). Unmodified code ran in the worktree with `CARGO_TARGET_DIR=$HOME/.cache/nvide-p1-target`. Reproductions ran in a copy under `mktemp -d` with its own target directory, against real core and terminal host processes over NRPC. Times are from release builds where the text says so.

| Command | Result |
| --- | --- |
| `cargo test --offline --locked -p nvide-core` | exit code 0: 81 + 2 + 2 + 11 passed; 2 navigation tests ignored |
| `cargo test --offline --locked -p nvide-term -p nvide-ipc -p nvide-rpc-schema -p nvide-syntax` | exit code 0: 5 + 2 (term), 22 (ipc), 4 (schema), and 8 (syntax) passed |
| The 11 tests that the ledger names one by one | all exist in the files it names |
| Reproductions in the copy | below |

## Blockers

### B17. A small terminal output freezes the window

`crates/nvide-term/src/screen.rs:194`, `crates/nvide-render/src/lib.rs` (`scene_atlas`). Concerns P1-R6 and ADR-0025.

A program can put any number of combining marks on one cell. `draw` copies all of them into the line, the core passes the line on, and the UI shapes the whole line on its only thread. Shaping takes time in proportion to the square of their number.

Reproduced in two parts:

1. In the real core with its host, `cat` of a file with one letter and 1,000,000 marks (U+0301) gives a view with a terminal line of 2,000,000 bytes. With 8,387,000 marks each answer has 16.8 MB and takes about 0.27 seconds (release). With 12,000,000 the answer passes the NRPC limit and the terminal is lost, which the editor survives.
2. `nvide_render::shape_text`, which shapes as the window does, took 0.18 seconds for 10,000 marks and 18.6 seconds for 100,000 (release). 100,000 marks are 200 KB of output.

So a program or `cat` of a hostile file can stop the window for as long as it wants. The user can then neither type, hide the terminal, nor save, and has to kill NVide. The core keeps the text, so nothing is lost. P1-R6 asks that the terminal is isolated from core and UI. The core is safe, the UI is not. ADR-0025 also says "View messages are bounded by the window", which is false here.

I did not run the window itself. That it shapes the whole line is read from `pane_blocks` in `crates/nvide-ui/src/lib.rs` and from `scene_atlas`.

Smallest fix: take only a few marks of each cell in `draw`, for example `.iter().take(8)`, and add a golden screen for it. In a trial the terminal lines of the same three files had 28 bytes, answers took at most 4 ms, and the tests of `nvide-term` passed.

### B18. ADR-0025 says that the UI can be restarted without losing state

`docs/adr/ADR-0025-phase-1-editor-protocol.md:36`. The core ends when the UI ends: `serve` returns when the connection closes, and `CoreSupervisor` kills its core when it is dropped.

Reproduced: open a directory, type, delete, yank a line, open a terminal, and close the connection. The core exits. After a new start the text and the windows are back from the session, but `u` says "no undo is available", `p` says "nothing to put", and the terminal and its programs are gone.

A later phase that attaches a UI again, such as remote work, would rely on this sentence. Smallest fix: "the UI holds no state of its own. The core ends with the UI, and the session (ADR-0028, ADR-0029) brings back text and windows, but not undo history, the register, or the terminal."

Line 18 should change with it: the connector now offers `1.3` to `1.0`, because ADR-0031 and ADR-0032 added minors.

### B19. P1.3 does not say how anything is measured

`docs/phase-1/P1.3-dogfood-startup.md`. The plan asks P1.3 for "coding-time capture". The document defines what counts, but not how to capture it, and nothing in the repository does.

- **Dogfood:** "minutes in which a tracked file in this repository was saved, recorded per editor". NVide records nothing, the configuration has no file access (ADR-0024), and the time of a file does not say which editor saved it. It cannot be found out afterwards either. Whoever starts the 14 days with this text can end them without usable evidence.
- **Cold start:** "process creation to the present of the first frame that shows file text and accepts input". No tool or method is named, and NVide does not report it. The limit is 500 ms, so the method and its error matter. The ledger's warm numbers came from polled screenshots.

Smallest fix, in the document: name one method for each. For coding time, a small script can watch the tracked files and write one line for each minute. It can tell NVide's saves by the temporary file `.<name>.nvide-<process>-<number>.tmp`. For the start, name the source of the start time, the way the frame is caught (a frame-capture tool or a high-speed video), its error, and the raw file that is kept. Definition, workload, samples, and pass rules are sound.

## Notes

- **N41** ADR-0028 contradicts itself. "Pros" says "a core crash costs about a second of typing, and no save path changes", and "Cons" says "the whole snapshot is written each time". Since ADR-0029 no answered edit is lost, and this ADR now moves saves to another thread. The decision above points to ADR-0029 and the error is on the safe side, so this is a note. Smallest fix: rewrite both lines.
- **N42** `:w` through a symbolic link whose target does not exist replaces the link with a file (`Replacement::write` in `document.rs`), although the comment there says that a link must not be replaced. Reproduced: `dangle -> nowhere`, `:e dangle`, type, `:w`: `dangle` is a regular file and `nowhere` does not exist. No text is lost. Smallest fix: refuse, or follow the link when it is read.
- **N43** P1.2 says that `BufWritePost` fires after the atomic rename. ADR-0028 has an exception: a handler that saves the same file again gets no second event when that save is late. P1.2 is what a handler's author reads, so it needs that sentence, and that the event can come after later keys.
- **N44** P1.1 says that an unlisted key shows `Unsupported`. In the explorer nothing is shown (`explorer.rs`, the last arm of `handle`). Reproduced with `z`, `:`, and `q`. So `:q` right after `nvide .` does nothing without a word.
- **N45** The status message has no limit. Reproduced with a mapping that prints 17 MB: each request fails with "core failure" until the next key. Only the user's own configuration did this here. Smallest fix: cut the message in `answer`.
- **N46** One key request with much text is slow: 10,000 characters took 0.3 seconds, and 100,000 more than five (release), after which the UI gives up. The UI sends one key or one composed text at a time and has no paste, so this cannot be reached today. It matters when paste comes.
- **N47** The session keeps the root of the explorer, but not which directories were open. ADR-0028 says that it stores "the explorer".
- **N48** ADR-0027 says that the core waits at most one second for each answer. That is right, but a host that never connects, or ends at once, is reported after five seconds. The editor does not wait meanwhile.
- **N49** The ledger's walkthrough and its commits are of the first version, which the ledger says. The walkthrough should be repeated on the commit that closes Phase 1.

## What I tried and what held

- **P1-R1:** CRLF, a byte order mark, no last newline, an empty file, and NUL bytes come back unchanged after an edit and undo. Permissions and valid links stay. Refused with a reason and without a change: text that is not UTF-8, directories, pipes, devices, and link loops. A read-only file, a missing directory, and a directory in place of the file: "not saved", still dirty, `:q` asks. A file that appeared, changed, or went away: `:w` refuses, `:w!` and `:e!` do what they say. Closing the window with unsaved text is refused.
- **P1-R2:** about 50 key sequences of P1.1 on real text did what the matrix says, with counts, `cw`, both visual modes, search, replace, and undo of several cursors in one step. Unlisted keys and commands were named in the status line outside the explorer.
- **P1-R3:** explorer, splits, tabs, and shared text. Eight panes until "no room for another window". Sizes from 0×0 to 65535×65535: no pane passed its area. After `:qa` and a new start the windows, the focus, and the positions were back.
- **P1-R4:** by its tests, and by reading: 8 ms wait, 4 MiB limit, a result counts only for its version. A Rust file with one line of 1 MB took at most 16 ms for a key (release).
- **P1-R5:** endless loops, also behind `pcall` and in a finalizer, endless memory, endless recursion, and an endless metatable ended with an error or nothing, and the core lived. No `io`, `os`, `package`, `debug`, `load`, or `dofile`. Order, cancellation with a reason, errors with file and line, disabling after three errors, and `:reload` are as in P1.2. Handlers that raise each other end with one report each time.
- **P1-R6, apart from B17:** `yes` for three seconds: no view took longer than 15 ms, and the host used 24 MB. A stopped host is killed after 1.0 second and reported. A host that ends at once, hangs, or starts after two seconds with 800 waiting keys never blocked for more than 1.2 seconds (debug build). A new terminal starts afterwards. After `kill -9` of the core, host and shell are gone.
- **P1-R7:** a killed core gives back text, also Untitled, which never gets a path. A second editor says that it keeps no session. A file that changed meanwhile: the text comes back, and `:wa` does not overwrite. Garbage in the session file is set aside and reported, and one changed bit keeps what is before it. `:qa!` discards. Autosave waits for normal mode and does not overwrite an external change.
- **ADR-0025:** an unknown message, an empty one, and one for another host get an error, and the core lives. Damaged, oversized, repeated, and half frames end the core with a reason. The supervisor then restarts it (by reading). 60 changed key messages caused no panic.
- **Long lines:** a file of 24 MB in one line opened in 54 ms, and a key took at most 0.19 seconds (release).

## Not checked

- The window itself, input methods, fonts, Windows, and macOS. CI for this commit was still running and is not counted.
- The colors of the golden files against the grammars. The other reviewer goes deeper there and into Lua.
- Results of P1.3, power loss, and network drives. That opening a file reads on the thread that answers is an open point in the ledger.

## Verdicts

| # | Item | Verdict | Reason |
| --- | --- | --- | --- |
| 1 | ADR-0024 Lua configuration | **AGREE** | Limits and missing libraries hold |
| 2 | ADR-0025 editor protocol | **DISAGREE** | B18, and the bound of B17 |
| 3 | ADR-0026 syntax | **AGREE** | Limits and dependencies match the code |
| 4 | ADR-0027 terminal host | **AGREE** | What it says holds. B17 is a gap in the code. N48 |
| 5 | ADR-0028 sessions and saving | **AGREE** | N41, N47 |
| 6 | P1.1 modal actions | **AGREE** | N44 |
| 7 | P1.2 autocmds | **AGREE** | N43 |
| 8 | P1.3 dogfood and startup | **DISAGREE** | B19 |
| 9 | P1-R1, P1-A1 (files) | **AGREE** | N42 |
| 10 | P1-R2, P1-A1 (editing) | **AGREE** | |
| 11 | P1-R3, P1-A2 | **AGREE** | N47, N49 |
| 12 | P1-R4, P1-A3 (syntax) | **AGREE** | Mostly by its tests |
| 13 | P1-R5, P1-A3 (Lua) | **AGREE** | N45 |
| 14 | P1-R6, P1-A4 | **DISAGREE** | B17 |
| 15 | P1-R7, P1-A5 (session part) | **AGREE** | |

These verdicts count only for the reviewed commit.
