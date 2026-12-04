- Kernel: `time::SignedDuration` and `Date::weekday` are gone; use `time::Duration` and `Date::day_of_week`.
  `tenancy::TenantScoped` / `ScopeExt` are kernel-internal now; modules filter by tenant through `tenant.db()`.
