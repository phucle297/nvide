# ADR-0026: Phase 1 syntax highlighting

- Status: Accepted
- Owner: Tech lead
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-25 the project owner directed this agent to implement, merge to `main`, and push without waiting for review. That directive permits implementation; it is not a review verdict.
- Date: 2026-12-25
- Extends: ADR-0001, ADR-0011

## Context

The Architecture parses with Tree-sitter on a background thread, applies a result only when its version matches, and loads grammars dynamically. Phase 1 needs only Rust and Lua.

## Decision

- `nvide-syntax` depends on no other NVide crate, and only `nvide-core` depends on it.
- The Rust and Lua grammars and their published highlight queries are linked statically. Dynamic grammar loading waits for a phase that needs more languages.
- Phase 2 adds TypeScript, JavaScript, Python, Go, JSON, TOML, and Markdown in the same way, which completes the fixed MVP set of P2-R6. Languages beyond that set need the dynamic loader. Code inside Markdown fences has one color.
- One thread parses. Each request carries a document, a version, and the text; the worker finds the changed range itself and reuses the previous tree. It drops the text and tree of a closed document.
- The core waits at most 8 ms for the current version. After that it answers without colors and sets `refreshMs`, and the UI asks again.
- The colors of a window are found on the core thread, from the parsed text and only for the visible lines. Markdown text inside those lines is parsed there too, because it has a grammar of its own. Together this takes at most about 50 ms for a window; what is not found by then has no color.
- Files over 4 MiB are shown without colors.

## Alternatives

- Dynamic grammars now would add a loader, a file format, and a trust decision for two languages.
- Parsing on the core thread would delay typing in large files.

## Pros/Cons

Pros: no plugin or loader surface, and typing never waits longer than the limit.

Cons: grammars increase the binary size, and each edit copies the text.

## Consequences

Builds need a C compiler for the grammars.

## Migration

A loader can later supply the same language and query pair.

## Scalability

Queries run only over visible text.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-lead.md`](../reviews/8901cf0-phase1-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-independent.md`](../reviews/8901cf0-phase1-independent.md) |
