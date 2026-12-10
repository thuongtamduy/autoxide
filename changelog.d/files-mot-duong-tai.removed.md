- Module `files`: `POST /api/v1/files` (the content in the request body), the upload sessions
  (`/api/v1/files/upload-sessions`) and the S3-only direct upload of the same path `POST /api/v1/files/uploads`
  are replaced by the one upload flow; the tools `files.upload_file`, `files.create_upload`, `files.confirm_upload`
  and the `*_upload_session` / `files.upload_part` tools are gone, as are the settings
  `AUTOXIDE_FILES_DIRECT_MAX_BYTES`, `AUTOXIDE_FILES_DIRECT_UPLOAD_SECONDS`, `AUTOXIDE_FILES_SESSION_MAX_BYTES`,
  `AUTOXIDE_FILES_SESSION_PART_MAX_BYTES` and `AUTOXIDE_FILES_SESSION_HOURS`.
