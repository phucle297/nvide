# ADR-0029: Phase 2 recovery log

- Status: Accepted
- Owner: Core owner
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-28 the project owner directed this agent to start Phase 2 before the Phase 1 exit gates close. That directive permits implementation; it is not a review verdict and does not close Phase 1.
- Date: 2026-12-28
- Extends: ADR-0005, ADR-0017, ADR-0028. Serves P2.3 and P2-R7

## Context

ADR-0028 stores a snapshot about one second after the last key, so a crash can lose the text typed since. Phase 2 requires that a crash restore loses no acknowledged edit.

## Decision

- An edit is acknowledged when the core answers the request that made it. Before it answers, the core hands every text change of that request to the operating system. An acknowledged edit therefore survives the end of any NVide process.
- It does not promise to survive a power loss or a system crash. Waiting for the disk took 0.2 to 1.4 seconds in measurements, which is too slow for each key.
- The session of ADR-0028 stays the snapshot. Beside it, a log holds the edits since that snapshot as records of a length, a document, its edits, and a hash. Undo and redo are logged as the edits they make.
- The log starts with the hash of the snapshot it continues. A snapshot is written first and the log is emptied after it. A log that continues another snapshot is older than the current one and is ignored.
- A request that opens, closes, or saves a document, or makes one changed or unchanged, writes a new snapshot before the answer. The log then only needs edits of changed documents.
- The snapshot is also renewed as in ADR-0028. When the unsaved text is over 16 MiB, it is renewed only for the reasons above and when the log passes 16 MiB. The rule that text over 16 MiB is not stored is withdrawn.
- If a change cannot be logged, the core tries a snapshot. If that fails too, the status line says that changes are not protected.

### Recovery

- The core reads the snapshot, applies the log, and writes a new snapshot.
- An incomplete last record belongs to a request that was never answered, so it is dropped. A complete record that fails its hash or does not fit the text is damage. The edits before it are used, the log is kept as `*.log.damaged-<seconds>`, and the report says so.
- Recovered text that equals the file is not unsaved, which covers a crash between saving and the next snapshot. A file whose content hash changed otherwise is a conflict, and `:w` refuses as in ADR-0028. Modification times are not compared, because equal content with a new time is no conflict.
- The status line reports which files got text back, which conflict, and which log was damaged.

### Crash matrix

| Process that ends | Before the answer | After the answer |
| --- | --- | --- |
| UI | The core stores a snapshot when the connection ends | The same |
| Core | The edit is either whole or absent; earlier ones are kept | The edit is kept |
| UI and core | As for the core | The edit is kept |
| Terminal, language, or Git host | Holds no text; nothing is lost | The same |

## Alternatives

- Flushing to the disk for each edit protects against power loss but blocks typing.
- Writing the whole snapshot for each request needs no log but costs time in proportion to all unsaved text.
- A log without snapshots grows without end and must be replayed from the start.

## Pros/Cons

Pros: no acknowledged edit is lost with a process, for one small write per edit.

Cons: two files must agree, and unsaved text is in both in plain form.

## Consequences

The buffer reports the edits of each change. Extmarks and language servers can use the same reports.

## Migration

The session format is unchanged. A session without a log is valid.

## Scalability

The work for a key is proportional to its edit. Recovery reads at most the unsaved text and the log.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-lead.md`](../reviews/d73a565-phase2-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-29 | `d73a565b95d6713ce9d0fbb4cde23f71dc52e23e` | [`docs/reviews/d73a565-phase2-independent.md`](../reviews/d73a565-phase2-independent.md) |
