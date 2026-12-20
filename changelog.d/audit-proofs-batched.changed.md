- Audit: checking a tenant's chain looks up the proofs of removed data batch by batch (only the subjects of the entries
  in the batch) instead of loading every proof of the tenant; a new index on `audit_forgotten` (`tenant_id`, `key_id`,
  `subject`, migration `m0007_forgotten_key_index`) lets a chain key rotation hand its proofs over without reading them
  all. `audit.clear_unkeyed_hashes` keeps going while the chain keys change under it (rotations in a row), up to five
  rounds, then reports the tenant as not finished instead of as a broken chain.
