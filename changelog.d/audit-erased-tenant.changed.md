- Module `audit`: deleting a tenant for good no longer deletes its audit log. The entries are kept
  (`Manifest::retained_tables`) with their before / after values and payload details erased right away (how the actor
  entered the tenant is kept), and
  the daily `audit.purge` job removes them once they are older than `AUTOXIDE_AUDIT_RETENTION_MONTHS`
  (Vietnam's Decree 333/2026/ND-CP requires keeping system logs for 12 months). The `audit.chain`
  doctor check skips the chains of deleted tenants, whose chain keys were destroyed with the tenant.
