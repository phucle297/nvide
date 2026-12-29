# ADR-0031: Phase 2 language host and workspace trust

- Status: Accepted
- Owner: Tech lead
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-28 the project owner directed this agent to start Phase 2 and the language server work. That directive permits implementation; it is not a review verdict.
- Date: 2026-12-28
- Extends: ADR-0002, ADR-0011, ADR-0015, ADR-0016, ADR-0017, ADR-0025, ADR-0027. Serves P2-R1, P2-R2, and P2-R3

## Context

P2-R1 asks for `nvide-lang` with a supervised lifecycle, cancellation, restart budgets, and a full resynchronization after a restart. P2-R2 fixes seven features: completion, hover, definition, references, rename, diagnostics, and format. The threat model names malicious workspace files. rust-analyzer runs build scripts and procedural macros of the project it reads.

## Decision

### Trust

- A language server starts only in a trusted workspace. Nothing is trusted at first.
- `:trust` trusts the directory NVide was opened for and everything below it. `:trust off` withdraws that and stops the servers. The message names the directory.
- The list is in the user's state directory beside the sessions. A project cannot trust itself, and a trusted directory is stored with its links resolved.

### Processes

- `nvide-lang` is a process that depends on `nvide-ipc` only. A background thread of the core starts it in the project directory and exchanges messages with it, so the core never waits for it. It exits when the core disconnects.
- The host owns the servers: `rust-analyzer` for Rust, and `typescript-language-server --stdio` for TypeScript and JavaScript. The user installs them. Only absolute directories in `PATH` are searched, so a project cannot supply a server.
- One server runs for each language and starts with the first document of that language.
- A server that ends is started again after a backoff that doubles from 200 ms. After five ends in 60 seconds it stays off and the status line says so. The core treats a lost host the same way.
- When a server ends, the host takes back the diagnostics that this server reported for files, because the next one says nothing about a file that became fine meanwhile. Those of other servers stay.
- After a restart of a server the host opens every document again with its current text and version. After a restart of the host the core does.

### Messages

- NRPC 1.2 adds one request and one reply between the core and the host. A peer with NRPC 1.1 keeps working without them.
- The request carries commands: open, change, and close a document; ask; and cancel. The reply carries events: answers, diagnostics, and server states. The host never waits for a server before it replies.
- Documents have a number and a version. Changes are the edits that the buffer reports, in characters. The host keeps the text and converts between characters and the UTF-16 positions of the protocol.
- The core drops an answer when the text of any document changed after the question. Edits and a list of diagnostics name the versions they were made for. Diagnostics for one of the last 256 versions move with the edits since then, because `rust-analyzer` does not send a list again that did not change. They stay on screen until newer ones come or their server ends.
- `refreshMs` is 50 while something happens and 500 otherwise, so no message is pushed to the UI. Errors and warnings use the background colors that panes already have, for the text and for the line number when numbers are shown, and the status line shows the problem of the cursor line.
- Files over 4 MiB, files outside the project, and files with a lone carriage return get no server.
- One question waits at a time. Any key cancels it, so a late answer never moves the cursor. At most 5,000 places are listed.
- A server message that cannot be read, or a position outside the text, drops that message and not the server.

### Edits

- Rename and format return edits for exact versions. The core applies all of them or none, and each document gets one undo node. Files that are not open get a tab first, so nothing is written without `:w`.
- The host puts the last place first and names the length of the text, so the core can check that every edit fits before it applies the first.
- A suggestion is a part of the insert session and its undo step. Suggestions with placeholders, or that need an import that the server only names later, are left out.
- Links and `..` are resolved before a file counts as part of the workspace. Handlers for an opened file run after the edits.
- Edits that overlap, leave the workspace, or create, rename, or delete files are refused.

### Use

| Keys or command | Action |
| --- | --- |
| `gd` | go to the definition; several are listed |
| `gr` | list the references |
| `K` | show what is known about the symbol until the next key; page keys scroll it |
| `Ctrl-Space` in insert mode | list suggestions below the editor; typing narrows them, the arrows or `Ctrl-N` and `Ctrl-P` choose, `Enter` or `Tab` accepts |
| `:rename name` | rename the symbol under the cursor |
| `:format` | format the file |
| `:problems` | show or hide the diagnostics of the project, the worst first; the list follows the servers |

## Alternatives

- Servers as direct children of the core would save a process, but a flood of output or a parser fault would reach the core.
- Pushed messages would avoid polling but need a second path beside `refreshMs`.
- Asking for trust when a project opens teaches people to agree. A command is explicit.

## Pros/Cons

Pros: a broken server costs only language features, and no project code runs before the user agrees.

Cons: the text of open documents exists in three processes, and trust is one more thing to learn.

## Consequences

Packages must install `nvide-lang` beside `nvide-core`. Git writes use the same trust.

## Migration

A remote agent can run the host and answer the same messages. Several servers for one language need a merge rule before they are allowed.

## Scalability

Changes cost in proportion to the edit. At most 10,000 diagnostics and 1,000 completions are kept.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-lead.md`](../reviews/d73a565-phase2-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-independent.md`](../reviews/d73a565-phase2-independent.md) |
