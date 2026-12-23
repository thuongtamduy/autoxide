- Rust contract: `autoxide_files::api::RecordFiles` (stable). The module that owns a record stops the files attached to it
  from being public without holding any permission on them: `withdraw` for good (a deleted record, a person's request),
  `hide` and `show` until further notice (a complaint, an authority's order). It works from a job, while the tenant is
  read-only, and while the module, or `files` itself, is turned off.
- Module `files`: a file hidden with its record shows `withheld_at`; its public address and share links answer `404`, and
  making it public or sharing it by link answers `409 files.file_withheld`. Events `files.file_hidden` and
  `files.file_shown`.
- Rust contract: `StartContext::module` (the name of the module being started).
