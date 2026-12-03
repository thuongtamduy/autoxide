- Module `tax`: the bundled `vn` pack (version 9) adds the 65% special consumption tax on beer for
  2025-07-01 to 2025-12-31, which earlier versions left out (Law 27/2008/QH12 as amended by Law 70/2014/QH13).
- Module `catalog`: `autoxide task catalog.load_restrictions` rejects a rules pack with text longer than its
  database column (such as a `legal_basis` over 300 characters) with `catalog.restriction_pack_too_long`,
  instead of `internal_error` on Postgres. Module `tax`: a tax pack with text longer than its column is
  rejected with `validation_failed` naming each field.
