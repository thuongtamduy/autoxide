- Kernel REST: removed `GET /api/v1/kernel/devtools/events` (use `GET /api/v1/audit?subject=<kind>:<id>`,
  which needs `audit.read`). The trait `RecordHistory` has one method, `history_page`, which now takes
  the caller's `Principal`; `history` and the default page that read 10 000 events are gone.
