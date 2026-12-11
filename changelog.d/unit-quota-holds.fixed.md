- Module `organizations`: archiving and reactivating the same unit at the same time could leave it active without
  counting against the unit limit. Each time a unit starts counting it now gets its own limit hold (remembered on the
  unit, migration `m0002_unit_quota_slots`), so concurrent requests never give back each other's hold. A request that
  raced such a change answers `409 organizations.unit_changed`.
