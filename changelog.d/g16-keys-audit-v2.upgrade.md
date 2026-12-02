- `autoxide migrate up` signs the audit chain head of every tenant (data upgrade `audit/u0001_sign_chain_heads`).
  Stop every server of the old version before migrating: an old server still writing audit entries after the upgrade
  writes them unsigned, and `autoxide doctor` reports them as tampered. Rolling back verifies each chain first and
  refuses a chain that was tampered with.
  While rolled back, the audit log is unkeyed again; upgrading again signs it as it then is.
  `autoxide rollback` past this release drops the audit chain signatures and chain keys, so it asks for
  `--accept-data-loss`.
