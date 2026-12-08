- Modules `media` and `conversations`: a role granted at depth `own` no longer reaches records that have no owner —
  media items whose uploader was deleted, unassigned conversations and call-back requests, calls without an agent —
  through a direct id (read, change, take, call, play a recording). Lists already left them out; now every path
  agrees.
