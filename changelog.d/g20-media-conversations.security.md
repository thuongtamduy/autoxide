- Modules `media` and `conversations`: a role granted at depth `own` no longer reaches records that have no owner —
  media items whose uploader was deleted, unassigned conversations and call-back requests, calls without an agent —
  through a direct id (read, change, take, call, play a recording). Lists already left them out; now every path
  agrees.
- Modules `media` and `conversations`: write commands decide on the latest committed row, not on a lagging read
  replica — a conversation just moved to a colleague can no longer be answered, closed, blocked, drafted or handed
  over by the previous assignee, nor a call-back worked or a recording deleted on stale data, nor a media item purged
  by a former uploader.
