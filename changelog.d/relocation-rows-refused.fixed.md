- Tenant split / merge: a row whose primary key another tenant of the target database holds (a copy kept by an earlier
  split) is listed by the dry run as a `taken` conflict; a value unique across tenants is reported as such. One that
  appears after the freeze step fails the run with `tenancy.relocation_rows_refused` before anything is written (a
  merge also checks again inside the copy transaction and rolls back), and the tenants serve again, instead of the copy
  skipping the row and the verify step looping.
