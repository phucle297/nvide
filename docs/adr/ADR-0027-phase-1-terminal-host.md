# ADR-0027: Phase 1 terminal host

- Status: Accepted
- Owner: Tech lead
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-25 the project owner directed this agent to implement, merge to `main`, and push without waiting for review. That directive permits implementation; it is not a review verdict.
- Date: 2026-12-25
- Extends: ADR-0002, ADR-0011, ADR-0014, ADR-0016, ADR-0017, ADR-0025

## Context

ADR-0014 requires `portable-pty`/ConPTY with a proven emulator, and the Architecture puts it in an `nvide-term` process so that a runaway terminal cannot stop the core.

## Decision

- `nvide-term` runs one shell in a PTY through `portable-pty` and emulates the screen with `alacritty_terminal`. It depends on `nvide-ipc` only.
- The core starts the host and is its NRPC 1.1 client. The host answers the existing `KeyRequest` and `ViewRequest` with an `EditorView` that has one pane, so there are no terminal-only messages. The role `terminal`, the mode `terminal`, page keys, cell colors, and `refreshMs` are added to NRPC 1.1, which has not been released.
- `refreshMs` replaces the `pending` flag. The host asks for 16 ms while output arrives and 100 ms when it is quiet.
- The core starts the host on a background thread and waits at most one second for each answer. A host that never connects is reported after five seconds, and editing goes on meanwhile. A late, broken, or ended host is killed and reported in the status line; text and windows are unaffected. The core does not restart it, because a new shell cannot continue the old one. The user opens a new terminal.
- The host exits when the core disconnects, and its shell gets a hangup.
- Only an explicit user action opens a terminal. It runs the user's own login shell in the core's directory. Terminal output cannot read or set the clipboard.
- One terminal exists at a time. Several terminals, links, and shell integration wait for a later phase.

## Alternatives

- The PTY code inside `alacritty_terminal` would avoid a dependency but departs from ADR-0014.
- Pushed frames would avoid the quiet 100 ms request but need a second message path.
- Sending raw bytes to the UI would put emulation and its failures in the UI process.

## Pros/Cons

Pros: a crash loses only the terminal, and the UI draws one kind of pane.

Cons: a visible quiet terminal costs ten small requests per second.

## Consequences

Packages must install `nvide-term` beside `nvide-core`.

## Migration

Several sessions can add an identifier to the requests. Remote terminals can answer the same requests from an agent.

## Scalability

Output is emulated in the host, and only visible lines cross NRPC. History is limited to 10,000 lines.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-lead.md`](../reviews/8901cf0-phase1-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-independent.md`](../reviews/8901cf0-phase1-independent.md) |
