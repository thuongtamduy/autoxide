- Module `address`: importing a list or mapping table that a later import replaced imports it again instead of reporting
  that nothing changed; only the one in use counts as already imported.
- Module `address`: when the first automatic import stops before the old-to-new mapping table, the next hourly run
  imports it.
- Module `address`: the `ETag` of `GET /api/v1/address/unit-mappings` is read before the data, so an import in between can
  no longer leave a client with old data and the new `ETag`.
