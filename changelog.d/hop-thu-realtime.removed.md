- Kernel: the request website `autoxide_kernel::unstable::tenancy::{Site, SiteQuery, SITE_PARAM, site_not_found}`
  (a page per organization unit, picked by `?site=` or by a domain bound to the unit), `TenantDirectory::site_of_domain`
  and `DatabaseRegistry::domain_site` are removed, with the error codes `site_not_found` and `invalid_site`: no module
  used them since the public pages of organizations were cut. A domain can still be bound to a unit (it follows the
  branch when the branch is split off into its own tenant).
