- Kernel (unstable): `SettingSystem::guard` lets a module check a tenant-level setting change against the tenant's
  data (REST, platform staff and MCP), inside the write transaction, and refuse it with its own error.
