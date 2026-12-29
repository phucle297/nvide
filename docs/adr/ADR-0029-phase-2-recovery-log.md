# ADR-0029: Phase 2 recovery log

- Status: Accepted
- Owner: Core owner
- Approval required: ADR acceptance rule: tech lead plus one reviewer
- Prepared-by principals: `agent:claude-code`
- Authorization: on 2026-12-28 the project owner directed this agent to start Phase 2 before the Phase 1 exit gates close. That directive permits implementation; it is not a review verdict and does not close Phase 1.
- Date: 2026-12-28. The project owner approved the change to one file on 2026-12-29
- Extends: ADR-0005, ADR-0017, ADR-0028. Serves P2.3 and P2-R7

## Context

ADR-0028 stores a snapshot about one second after the last key, so a crash can lose the text typed since. Phase 2 requires that a crash restore loses no acknowledged edit.

## Decision

- An edit is acknowledged when the core answers the request that made it. Before it answers, the core hands every text change of that request to the operating system. An acknowledged edit therefore survives the end of any NVide process.
- It does not promise to survive a power loss or a system crash. Waiting for the disk took 0.2 to 1.4 seconds in measurements, which is too slow for each key.
- One file is the log. Its records are snapshots, which are the session of ADR-0028, and the edits of one request. Each has a length and hashes. A snapshot replaces everything before it, and edits belong to the snapshot before them. Undo and redo are logged as the edits they make.
- A request that opens, closes, or saves a document, or makes one changed or unchanged, adds a snapshot before the answer. The edits after it are then only those of changed documents.
- The core answers after it added to the open file. It waits at most two seconds for a file to be created, renamed, or removed: at the start, at the end, and when the file in use failed or is gone.
- When old records make the file larger than four times the last snapshot and 1 MiB, another thread creates a file with the next number. The core goes on with the old file until the new one exists. Then it writes a snapshot there and uses only that file. The thread flushes the new file to the disk and removes the old ones after that, the oldest first. So a process that ends leaves a file with a whole snapshot at every moment, and replacing a file adds no loss when the power fails. A session file that was never flushed can still be lost then.
- A normal end writes a snapshot without discarded text first. Its file is the last one to go, so discarded text does not come back when the disk is late.
- While the disk does not create the new file, the timed snapshots wait, so that the old file does not grow by all unsaved text each second.
- The snapshot is also renewed as in ADR-0028. When the unsaved text is over 16 MiB, it is renewed only for the reasons above and when the log passes 16 MiB. The rule that text over 16 MiB is not stored is withdrawn.
- If a change cannot be logged, the core tries a snapshot. If that fails too, the status line says that changes are not protected.

### Recovery

- The core takes the file with the highest number that has a whole snapshot, reads its last snapshot, applies the edits after it, and goes on in the same file. A newer file without a whole snapshot was just begun and is ignored.
- An incomplete last record belongs to a request that was never answered, so it is dropped. A complete record that fails its hash or does not fit the text is damage. The records before it are used, a copy of the file is kept as `*.damaged-<seconds>`, and the report says so. That holds also for damage in an old part of the file: what follows it is only in the copy.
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
- A snapshot file and a log beside it, which was the first design, needs a rename or a new file for each snapshot. On a busy disk the core then took longer than the UI waits.
- Writing the snapshot on another thread after the answer would lose acknowledged edits when the core ends first.

## Pros/Cons

Pros: no acknowledged edit is lost with a process, for one small write per edit.

Cons: earlier snapshots stay in the file until it is replaced, in plain form.

## Consequences

The buffer reports the edits of each change. Extmarks and language servers can use the same reports.

## Migration

This is the second format of the session. The first one, with its separate log, is read and then replaced. When it is newer than the last whole snapshot of the second format, an older NVide wrote it, and it is used. It is removed only after a snapshot replaces it.

## Scalability

The work for a key is proportional to its edit. Recovery reads at most the unsaved text and the log.

## Approval record

| Role | Reviewer principal | Verdict | UTC date | Reviewed commit | Artifact |
| --- | --- | --- | --- | --- | --- |
| Tech lead | `agent:claude-code/phase2-lead-review` | AGREE | 2026-12-29 | `91e3f5161617ce00616191c203e20601fb9f6b9c` | [`docs/reviews/91e3f51-session-file-lead.md`](../reviews/91e3f51-session-file-lead.md) |
| Independent reviewer | `agent:claude-code/phase2-independent-review` | AGREE | 2026-12-29 | `91e3f5161617ce00616191c203e20601fb9f6b9c` | [`docs/reviews/91e3f51-session-file-independent.md`](../reviews/91e3f51-session-file-independent.md) |

Both reviewers accepted the first design, with a separate log, at `d73a565`: [lead](../reviews/d73a565-phase2-lead.md), [independent](../reviews/d73a565-phase2-independent.md).
