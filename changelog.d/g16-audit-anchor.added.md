- Audit checkpoints outside the database: with `AUTOXIDE_AUDIT_ANCHOR_DIR` set, every 15 minutes each tenant's audit
  chain gets a checkpoint signed with the tenant's Ed25519 key (sequence number and chain hash only), written once to
  that directory. `autoxide doctor` compares the chain with the newest checkpoint and `autoxide task
  audit.verify_anchors` with all of them, so a chain cut back or rebuilt before a checkpoint is reported. Connector
  modules can provide another store through `AuditAnchor`.
