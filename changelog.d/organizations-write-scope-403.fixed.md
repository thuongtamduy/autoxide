- Module `organizations`: `PATCH /api/v1/organizations/units/{id}` and `POST …/units/{id}/move` answer
  `403 org_out_of_scope` to a caller who can read the unit but not write it (was `404`); `404` stays for a unit the
  caller cannot read.
