- `ShareKind::guarded_by(permission)` (experimental tier): sharing a record the caller does not own, or choosing it for an
  API key "for selected records only", needs that extra permission (403 `kernel.share_guard_missing`); the owner always may.
  Sample module `notes` uses it with `notes.read_personal`.
