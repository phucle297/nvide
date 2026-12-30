# ADR-0025: Phase 1 editor protocol

- Status: Accepted
- Owner: Tech lead
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-25 the project owner directed this agent to implement, merge to `main`, and push without waiting for review. That directive permits implementation; it is not a review verdict.

- Date: 2026-12-25
- Extends: ADR-0001, ADR-0012, ADR-0015, ADR-0020

## Context

Phase 0 sends one insertion and returns the whole buffer. Modal editing needs keys to reach the core, and the UI needs only what is visible.

## Decision

NRPC `1.1` adds messages without changing `1.0` ones. ADR-0031 and ADR-0032 add `1.2` and `1.3`. The connector advertises every minor from the newest to `1.0`; the listener selects the highest common minor.

- `KeyRequest` carries one key, or the text that an input method composed, its modifiers, and the visible rows and columns.
- `ViewRequest` asks for the current view after a resize or reconnect, without a key.
- `OpenRequest` opens the path named on the command line.
- All three return an `EditorView`: a list of panes, the mode, the title and dirty flag of the focused file, the status message, the command line, the cursor's line and column, the buffer version, and whether to exit. A pane is a rectangle of cells with its header, visible lines, cursors, and selections. The explorer is an ordinary pane.
- A view with a nonzero `refreshMs` can change without a key press, for example when highlighting finishes. The UI asks again with `ViewRequest` after that time.
- `ViewRequest` can also ask whether the window may close; the answer is the view's exit flag.

The core owns buffers, modes, registers, files, the window layout, and the scroll position. The UI holds only the last view and never edits it. The Phase 0 `EditRequest` stays for the P0.2 benchmark.

## Alternatives

- Resolving keys in the UI contradicts the Architecture's typing path.
- Sending the whole buffer per key fails on large files.

## Pros/Cons

Pros: bounded messages, one writer, and a UI that holds no state of its own.

The core ends with its UI. A UI that starts again gets a new core, and the session (ADR-0028) brings back text, windows, and cursors, but not undo history, registers, or the terminal.

Cons: scrolling costs a round trip.

## Consequences

View messages are bounded by the window, not the file or what a program prints. A line is cut at the window's width, a terminal cell shows at most eight combining marks, and the status message has at most as many characters as the widest window. Only the command line is as long as what was typed. So the Phase 0 limit on buffer size applies only to `EditRequest`.

## Migration

Later fields extend minor versions without reusing field numbers.

## Scalability

Damage tracking may later send changed lines only.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-lead.md`](../reviews/8901cf0-phase1-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-independent.md`](../reviews/8901cf0-phase1-independent.md) |
