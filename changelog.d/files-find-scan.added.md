- Module `files`: files are found by name in global search (kind `files.file`), and the overview figure
  `files.blocked_by_scan` counts files quarantined or whose virus scan failed.
- Module `files`: event `files.scan_failed` (only `file_id`) when a virus scan fails for good.
- Module `files`: files carry `version`; the MCP tool `files.rename_file` takes it to refuse overwriting a newer change, and
  `files.read_file` takes `variant` to read a thumbnail.
