- Module `files`: resumable uploads in parts (`/api/v1/files/upload-sessions`), on disk and on S3 alike:
  start a session, send numbered parts with their SHA-256 (in any order, several at once, again after a cut),
  ask which parts arrived, complete into one file (storage quota and `files.file_uploaded` as usual) or cancel;
  abandoned sessions are removed by an hourly job. MCP tools of the same names; settings
  `AUTOXIDE_FILES_SESSION_MAX_BYTES`, `AUTOXIDE_FILES_SESSION_PART_MAX_BYTES`, `AUTOXIDE_FILES_SESSION_HOURS`.
