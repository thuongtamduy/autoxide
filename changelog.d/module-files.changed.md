- **Breaking (Rust):** `autoxide_files::api::Files` has a new required method, `public_now`: a fake of your own must implement
  it.
- The error code `files.evidence_unavailable` is now `files.not_running`: `RecordFiles::store` answers it too when the module
  is turned off.
