- Module `content` (part 2 of 4): drafts, revisions, publishing, schedules, redirects, edit locks, categories, tags,
  authors, legacy menus and content types read and write through the kernel's `db` layer (`#[derive(Record)]`,
  `tenant.db()`); the REST API, the MCP tools, the error codes and the schema are unchanged. The admin list of
  entries, the public reads and the nightly revision pruning still use SeaORM until the kernel has what they need.
