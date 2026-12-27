- `Later::for_tenant` and `LaterContributions::for_tenant` (stable): what another module publishes, or `None` for a tenant
  whose plan does not include that module. The kernel looks the plan up; the publishing module checks nothing.
- `TenantDirectory::module_enabled` (stable): whether a tenant's plan includes this module, for a public endpoint that finds
  the tenant from a link's token.
- Test kit: `FakePlans::set_modules` gives a tenant only the modules you name.
