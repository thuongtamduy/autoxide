- The migration helpers for upgrading old schemas: `event::outbox_migration`, `outbox_actor_migration`,
  `outbox_access_migration`, `event::tenant_table`, `job::jobs_migration`, `job::tenant_table`,
  `telemetry::trace_context_migration`, the module `tenancy::migration` (`adopt`, `list_index`, `TenantTable`) and the
  `*_migration` functions of throttle, tokens, antispam, sync, uploads and distribution.
- The webhook endpoint pause reason `review_after_upgrade`, which only an old upgrade step set.
- `SecretKey::phone_key` / `email_key` and the trait `VerifiedPhoneTokens`, left from the removed phone sign-in.
