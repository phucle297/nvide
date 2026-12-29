# ADR-0030: Phase 2 project search

- Status: Accepted
- Owner: Core owner
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-28 the project owner directed this agent to start Phase 2 before the Phase 1 exit gates close. That directive permits implementation; it is not a review verdict.
- Date: 2026-12-28
- Extends: ADR-0001, ADR-0011, ADR-0025. Serves P2-R5

## Context

The Architecture asks for a streaming, ripgrep-class project search in `nvide-search` that respects ignore files. P2-R5 adds that unreadable paths and binary files must not end the search.

## Decision

- `nvide-search` depends on no other NVide crate, and only `nvide-core` depends on it. It walks files with ripgrep's `ignore` crate and matches with `regex`.
- A search is literal and smart-case, like `/`. Regular expressions wait for a request.
- One background thread reads files in name order and sends matches as it finds them, so results never move once shown. A new search, or closing NVide, stops the old one before its next file.
- `.gitignore`, `.ignore`, and Git's exclude files count, with or without a repository. Hidden files are searched and `.git` is not. Links are not followed.
- Files that are binary, not UTF-8, or over 64 MiB are skipped without a report, because NVide does not open the first two. A path that cannot be read is counted and the first one is named.
- A search stops at 10,000 matches and says so.
- Files with unsaved changes are searched as they are in the editor.
- The core reads at most 64 events for each answer and sets `refreshMs` while a search runs. No wire change is needed: the list is a pane.

### Use

| Keys or command | Action |
| --- | --- |
| `:grep text` | search the directory NVide was opened for, and list the matches below the text |
| `:grep` | show or hide the last list |
| `j` `k`, arrows, page keys, `Home`, `End` | move in the list |
| `Enter` | open the match; the list stays |
| `Esc` | return to the text; the list stays |
| `q` | close the list |
| `:` | return to the text and begin a command; the list stays |
| `Ctrl-W` then `j` | go to the list from the lowest window |

The list and the terminal share the lower part of the screen. Showing one hides the other, and a hidden terminal keeps running.

## Alternatives

- Running `rg` would need a second program on every platform.
- Several reading threads are faster in large projects but find matches out of order.

## Pros/Cons

Pros: the same rules as ripgrep, and the editor never waits for a search.

Cons: one thread, and a file is read whole.

## Consequences

The list can also show references and problems.

## Migration

A remote agent can run the same crate and send the same events.

## Scalability

Memory is bounded by the match limit, the event queue, and the largest file.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-lead.md`](../reviews/d73a565-phase2-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-independent.md`](../reviews/d73a565-phase2-independent.md) |
