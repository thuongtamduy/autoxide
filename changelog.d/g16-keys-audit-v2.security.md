- The audit log is now signed: every new entry and the head of each tenant's chain are an HMAC under a per-tenant
  chain key (wrapped with the installation key derived from `AUTOXIDE_SECRET_KEY`), so someone who can only write to
  the database can no longer edit, delete or insert entries, or move the chain back to the unkeyed format, without
  `autoxide doctor` reporting it. Existing chains keep their entries and are signed from the upgrade on.
