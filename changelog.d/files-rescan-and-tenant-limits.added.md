- Module `files`: `POST /api/v1/files/scan` (MCP tool `files.rescan_files`, permission `files.manage`) scans again,
  in the background, every file in the given virus scan states — `unscanned` files uploaded before a scanner was set
  up, `scan_failed`, or `clean` files after new virus signatures.
- Module `files`: tenant settings `files.allowed_types` and `files.max_bytes` narrow, for one tenant, the media types
  and the largest file accepted in uploads, within `AUTOXIDE_FILES_ALLOWED_TYPES` and `AUTOXIDE_FILES_MAX_BYTES`.
