- Module `files`, files on disk: sending a file or a part over a slow network is no longer cut off at
  `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`. It may take up to `AUTOXIDE_FILES_UPLOAD_LINK_SECONDS` while bytes arrive at
  1 KiB per second or faster; slower is cut off with `503 request_body_too_slow`.
- HTTP server (Linux): one large download over a slow network (2 KiB per second or faster) is no longer taken for a client that stopped reading.
- Module `files`: a file cannot be named `.` or `..`.
