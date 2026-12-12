- Module `notifications`: the `dedupe_key` of a notification is now unique per kind (and channel), not across the
  whole tenant, so one kind can no longer make another kind with the same key look already sent. Migration
  `m0003_dedupe_per_kind`; rolling it back needs a tenant without two kinds sharing a key.
