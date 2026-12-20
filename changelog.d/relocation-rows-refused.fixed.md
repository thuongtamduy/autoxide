- Tenant merge: a row another tenant of the target database holds by primary key (a copy kept by an earlier split) is
  listed by the dry run as a `taken` conflict. One that appears after the freeze step makes the copy step roll back and
  stop with `tenancy.relocation_rows_refused`, instead of skipping the row and looping between copy and verify.
