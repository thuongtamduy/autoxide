- Kernel: the runtime tenant guard now refuses a statement on a tenant handle that assigns `tenant_id` anything but
  the handle's own tenant in `SET` (`UPDATE … SET tenant_id = <other>` or `ON CONFLICT … DO UPDATE SET tenant_id =
  <other>`), even when the statement filters by the tenant: hand-written SQL could move a tenant's rows to another
  tenant.
