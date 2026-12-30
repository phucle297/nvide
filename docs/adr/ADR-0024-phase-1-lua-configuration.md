# ADR-0024: Phase 1 Lua configuration

- Status: Accepted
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
- Each file and each callback has an instruction limit, a time limit of one second, and a memory limit. Exceeding one is a reported error. Code can catch the memory error, but not the one of the other two: `pcall` and `xpcall` raise it again. `setmetatable` refuses `__gc` and `__close`, because Lua does not count what they do then. The limits are looked at every 100 Lua instructions, not inside a library call, so sorting a very long list again and again, or a call such as `string.find` with a costly pattern can still take long. The second holds for each file and each callback alone, so several endless loops together can take longer than the UI waits for the core. A looping `__close` that is added to a metatable later is not stopped either. The UI then restarts the silent core. The limits guard against mistakes in the user's own files, not against hostile code.
- Only the user configuration directory is read. A workspace cannot supply configuration, so opening an untrusted directory runs no code.
- `nvide.opt` sets typed options, `nvide.keymap.set` maps keys to P1.1 actions or a function, `nvide.autocmd` registers P1.2 handlers, and `nvide.cmd` runs a P1.1 command line. There is no `vim` table.
- `nvide.cmd` and `print` take effect after the running file or callback returns. `print` writes to the status line.
- Load order is core defaults, `init.lua`, `config/options.lua`, `config/keymaps.lua`, `config/autocmds.lua`, then `after/*.lua` in name order. Plugin steps are absent until Phase 3.
- One failing file is reported and the rest still load. `:reload` loads everything again.
- The directory is `$XDG_CONFIG_HOME/nvide` or `~/.config/nvide`, and `%APPDATA%\nvide` on Windows. Without it there is no Lua state.

| Option | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tabstop` | 1 to 16 | 4 | columns between tab stops |
| `expandtab` | boolean | `true` | `Tab` inserts spaces |
| `number` | boolean | `false` | show line numbers |
| `autosave` | 0 to 60000 | 0 | milliseconds without a change before changed files are saved; 0 is never (ADR-0028) |
| `leader` | one character | space | what `<leader>` means in later mappings |

An unknown name or a wrong type is an error on the line that set it. The other options in the Architecture example wait for the features they control.

`nvide.keymap.set(mode, keys, to, { desc = "…" })` takes mode `n`, `i`, or `v`. `to` is a function or keys, which are not mapped again. No timer decides between mappings, so one mapping cannot start another. Mappings do not apply in the explorer, on the command line, or to a key an operator, `g`, or `Ctrl-W` waits for.

```lua
nvide.opt.number = true
nvide.keymap.set("n", "<leader>w", ":w<CR>", { desc = "Save" })
nvide.keymap.set("n", "<leader>v", function() nvide.cmd("vs") end)
nvide.autocmd("BufWritePre", function(event)
  nvide.cmd("%s/\t/    /g")
end, { pattern = "*.rs" })
```

No Lua or settings surface is declared stable, so ADR-0015 windows do not apply yet.

## Alternatives

- Building the isolated host now would pull Phase 3 work forward.
- TOML configuration contradicts ADR-0006.

## Pros/Cons

Pros: small, starts without another process, and no ambient authority.

Cons: a defect in the Lua library could take down the core, and configuration may change before 1.0. The instruction limit does not interrupt one long call inside the Lua library, such as `string.find` with a pathological pattern.

## Consequences

Phase 3 must not load plugins into this state.

## Migration

The same `nvide.*` calls can move behind NRPC when the host exists.

## Scalability

The limits bound the cost of a callback on the core thread. Heavy work belongs in Phase 3 plugins.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-lead.md`](../reviews/8901cf0-phase1-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-30 | `8901cf09fdee985ea8e9ec127391dbae4b2c9a51` | [`docs/reviews/8901cf0-phase1-independent.md`](../reviews/8901cf0-phase1-independent.md) |
