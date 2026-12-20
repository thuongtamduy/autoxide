- Audit: the data upgrade `u0003_unkeyed_hashes` and the task `audit.clear_unkeyed_hashes` read and change entries in
  batches of 500 (by id) instead of loading every entry of a tenant. Running that task while `audit.rotate_chain_key`
  rotates the chain keys no longer leaves a proof signed with the retired key: the rotation's last batch signs again
  any proof written meanwhile, and the task reads the keys again when they changed under it.
