- Module `files`: virus scanning of uploads with ClamAV (`AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS`, clamd over TCP).
  Every new file is scanned in the background; until it is `clean` it cannot be downloaded
  (`409 files.scan_pending`), infected files are quarantined (`409 files.infected`, event
  `files.file_infected`, list at `GET /api/v1/files/quarantine`), failed scans are retried then marked
  `scan_failed`; `POST /api/v1/files/{id}/scan` scans again. Files show `scan_status`, `scan_threat` and
  `scanned_at`. Without the setting nothing changes: files are `unscanned` and downloadable at once.
