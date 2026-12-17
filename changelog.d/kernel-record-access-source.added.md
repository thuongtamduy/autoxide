- Kernel (experimental tier): `Principal::access_on` tells how the caller reads one shareable record —
  `RecordAccess::Scope` (their own permissions reach its unit), `RecordAccess::Share` (only because it is shared with
  them or with their API key) or `None` — from the same decision as `check_on`, so a module can treat readers the
  owner shared a record with differently, e.g. not hide fields from them.
  `Principal::access_on_many` answers the same for a page of records with one query for their shares.
