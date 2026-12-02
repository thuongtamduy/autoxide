- Kernel: `TenantSetting::formerly` and `TenantSetting::former_name`. A renamed per-tenant setting is read, set and
  removed only under its current name; a value stored under an old name is no longer read.
