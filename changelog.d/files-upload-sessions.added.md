- Module `files`: resumable uploads in parts (`/api/v1/files/upload-sessions`), on disk and on S3 alike:
  start a session (it holds the file's size in the tenant's storage quota), send numbered parts with their
  SHA-256 (in any order, several at once, again after a cut), ask which parts arrived, then complete: the parts
  are put together into one file in the background (`202`, follow the session until `completed`), or cancel.
  Abandoned sessions are removed by an hourly job. MCP tools of the same names; settings
  `AUTOXIDE_FILES_SESSION_MAX_BYTES`, `AUTOXIDE_FILES_SESSION_PART_MAX_BYTES`, `AUTOXIDE_FILES_SESSION_HOURS`.
