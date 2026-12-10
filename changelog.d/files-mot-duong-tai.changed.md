- Module `files`: one way to upload a file, the same whether files are kept on disk, on S3 or on R2:
  `POST /api/v1/files/uploads` gives where to send the bytes (a presigned URL of the bucket, or on disk an address
  of this API signed with a token that needs no sign-in), the client sends them there, then
  `POST /api/v1/files/uploads/{id}/complete` checks them and creates the file. Files larger than
  `AUTOXIDE_FILES_UPLOAD_PART_BYTES` (8 MiB) go in parts, each with its own address from
  `GET /api/v1/files/uploads/{id}/parts` (also how to resume after a cut and renew expired addresses); on S3
  they become a multipart upload. `DELETE /api/v1/files/uploads/{id}` cancels. MCP tools `files.start_upload`,
  `files.list_upload_parts`, `files.complete_upload`, `files.get_upload`, `files.cancel_upload`. New settings
  `AUTOXIDE_FILES_UPLOAD_PART_BYTES`, `AUTOXIDE_FILES_UPLOAD_HOURS`, `AUTOXIDE_FILES_UPLOAD_LINK_SECONDS`;
  `AUTOXIDE_FILES_MAX_BYTES` now defaults to 5 GiB (up to 64 GiB).
- Module `files`: completing an upload reads the content back and checks its real type from its first bytes: a
  type that is not allowed (`415 files.type_not_allowed`, naming the real type) or not in the group declared
  (`422 files.type_mismatch`, e.g. a program declared `image/png`) fails the upload; within the group the file keeps
  the real type; a declared text type must be UTF-8 without binary bytes.
- Module `files`: a file waiting for its virus scan longer than every retry can take (the server stopped during it)
  is marked `scan_failed` by an hourly job instead of staying `pending_scan`, and can be scanned again.
- Module `files`: presigned upload addresses on S3 and R2 sign `content-length`, so nothing larger than the declared
  size can be stored through them.
