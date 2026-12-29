- Moving a tenant to another placement, splitting a branch into its own tenant and merging tenants. Tenant exports and erasing
  a tenant stay as they are; to carry data into another tenant by hand, use the exports and imports of the modules
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/OPERATIONS.md#moving-data-between-tenants)).
  - Commands `tenant move`, `tenant purge-copy`, `tenant split`, `tenant merge` and `tenant relocation-status`.
  - REST `/api/v1/kernel/tenants/{id}/move`, `/api/v1/kernel/tenants/{id}/moves/{move_id}`, `/api/v1/kernel/relocations…` and
    `/api/v1/kernel/tenant/relocation…`, with their MCP tools.
  - Permissions `kernel.tenants.move`, `kernel.tenants.relocate` and `kernel.relocations.request`, the setting
    `AUTOXIDE_RELOCATION_DRAIN_SECONDS`, the events `kernel.relocation_started`, `…_finished` and `…_failed`, the tenant statuses `moving`, `maintenance` and `merged`, and the
    error codes `tenancy.relocation_*`, `tenant_move_*`, `tenant_moving` and `tenant_purge_current`.
  - The tables `kernel_tenant_moves`, `kernel_relocations` and `kernel_relocation_merges`.
- **Breaking (Rust), for modules in their own repository.** Delete what the module declares for splits, merges and moves:
  - `Manifest::relocation` with `Relocation`, `OnSplit` and `CombineRow`; `RelocationCheck`, `RelocateTable`, `MergeRemap`,
    `SwitchHook`, `Narrowed` and the types they take; `DormantContext::relocation_check`. Three things a `Relocation` also said move to
    `Manifest`: `.sealed(…)` / `.sealed_when(…)` (columns `autoxide secrets reseal` encrypts again: without it a value stays under
    the old root key) and `.access_scoped(…)` (tables that decide what someone may do in a unit).
  - `Manifest::unexported_tables` no longer covers the tables that follow a listed one: list each of them.
  - `TenantDirectory::link_tenants` and `LinkTenants`: use `resolve_link_token`. `InboundRequest::issued_by`: the tenant is always the
    one the address was made for. `EntitlementsHandle::recount`. `unstable::tenancy::{TenantMoves, TenantRelocations, TENANTS_MOVE}`;
    `SealedColumn` is now `autoxide_kernel::secret::SealedColumn`.
  - `autoxide_testkit`: `relocation_violations`, `TestApp::split_tenant`, `merge_tenant`, `skip_relocation_wait` and `skip_move_wait`.
