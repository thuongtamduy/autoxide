- Module `notes`: the list of notes takes `sort` (`created`, `updated`, `title`) and `q` (search in the title), on
  REST and in the tool `list_notes`; every sort has a matching index (migration `m0002`), so the first page of a
  large tenant no longer reads and sorts every note (100 000 notes: 18 ms → 2 ms on SQLite). The trash list has a
  matching index too.
- Module `notes`: a note carries `version` (the `ETag` of REST); the tool `update_note` takes it and answers
  `precondition_failed` for a stale one, like `If-Match`. New tool `get_note_stats` (behind the flag `notes.stats`).
  `notes_note.org_id` is NOT NULL (rows without a unit move to the root unit). Declares its personal-data retention.
