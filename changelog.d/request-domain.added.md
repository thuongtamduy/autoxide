- Kernel (stable): a handler that takes `tenancy::RequestDomain` learns which of the tenant's own domains the request came
  through and the organization unit that domain is attached to, so a module can serve one site per branch.
