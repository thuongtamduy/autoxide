- Module `audit`: new task `audit.rotate_chain_key` (`autoxide task audit.rotate_chain_key confirm=true`,
  with no server writing) rotates the audit chain key of every tenant, signs again with the new key the
  proofs kept for deleted accounts and adds an entry `audit.chain_key_changed`. Checking the chain accepts
  only proofs signed with the key in use. A rotation stopped half way blocks new audit entries and the
  retention purge, and `autoxide doctor` reports it until the task is run again with `resume=true`.
