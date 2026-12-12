- Module `files`: `PATCH /api/v1/files/{id}` renames a file (cleaned like at upload; `If-Match` / `ETag` guard against
  overwriting; `GET /api/v1/files/{id}` now returns the `ETag`, and files have `updated_at`), with the event
  `files.file_updated` and the MCP tool `files.rename_file`. `GET /api/v1/files` and `files.list_files` filter by name
  (`q`, accent-insensitive), media type (`content_type`, full or prefix such as `image/`), creation time
  (`created_from`, `created_to`) and virus scan state (`scan_status`). Migration `m0003_file_rename_and_filters`.
