# ADR-0024: Phase 1 Lua configuration

- Status: PROPOSED — IMPLEMENTATION AUTHORIZED BY OWNER, INDEPENDENT REVIEW PENDING
- Owner: Tech lead
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-25 the project owner directed this agent to implement, merge to `main`, and push without waiting for review. That directive permits implementation; it is not a review verdict.

- Date: 2026-12-25
- Extends: ADR-0006, ADR-0013, ADR-0016

## Context

ADR-0006 selects `mlua` with Lua 5.4. ADR-0004 puts plugins in a separate host, which does not exist until Phase 3, but Phase 1 needs options, keymaps, and autocmds.

## Decision

Phase 1 runs configuration in one Lua 5.4 state inside `nvide-core`. It is configuration, not a plugin host.

- The state has only the base, `string`, `table`, `math`, and `utf8` libraries. `io`, `os`, `package`, `debug`, `load`, and `dofile` are absent, and precompiled chunks are rejected.
- Each load and each callback has an instruction limit and a memory limit. Exceeding one is an ordinary reported error.
- Only the user configuration directory is read. A workspace cannot supply configuration, so opening an untrusted directory runs no code.
- `nvide.opt` sets typed options, `nvide.keymap.set` maps keys to P1.1 actions or a function, and `nvide.autocmd` registers P1.2 handlers. There is no `vim` table.
- Load order is core defaults, `init.lua`, `config/options.lua`, `config/keymaps.lua`, `config/autocmds.lua`, then `after/*.lua` in name order. Plugin steps are absent until Phase 3.
- One failing file is reported and the rest still load. The editor always starts.

No Lua or settings surface is declared stable, so ADR-0015 windows do not apply yet.

## Alternatives

- Building the isolated host now would pull Phase 3 work forward.
- TOML configuration contradicts ADR-0006.

## Pros/Cons

Pros: small, starts without another process, and no ambient authority.

Cons: a defect in the Lua library could take down the core, and configuration may change before 1.0.

## Consequences

Phase 3 must not load plugins into this state.

## Migration

The same `nvide.*` calls can move behind NRPC when the host exists.

## Scalability

The limits bound the cost of a callback on the core thread. Heavy work belongs in Phase 3 plugins.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | PENDING | PENDING | PENDING | PENDING | PENDING |
| Independent reviewer | PENDING | PENDING | PENDING | PENDING | PENDING |
