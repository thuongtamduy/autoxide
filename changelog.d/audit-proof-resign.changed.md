- Module `audit`: after a tenant's audit chain key is rotated, the proofs of deleted accounts are signed
  again with the new key (by the next entry written, or by the daily `audit.purge` job) and an entry
  `audit.chain_key_changed` is added to the chain; checking the chain accepts only proofs signed with the
  key in use.
