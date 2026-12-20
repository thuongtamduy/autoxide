- Kernel: offline sync pages through the records whose share ended with a keyset cursor (end time, share id), so a
  page never holds more than `limit` entries, even when one command ended thousands of shares at once (indexes on
  `kernel_shares` in migration `m0008_share_lifecycle`). A share that simply expired now reaches devices fenced to a
  unit even after the record's old change rows were cleaned up. Revoking a share no longer writes a change row.
