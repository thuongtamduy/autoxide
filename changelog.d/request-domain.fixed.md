- Attaching a domain to another organization unit takes effect at once on the server that did it (the cached list of
  verified domains is dropped).
- Merging a tenant into another keeps its domains on its own part of the tree: a domain of the whole merged tenant is now
  attached to the unit that tenant became, instead of to the receiving tenant as a whole.
- A change to a tenant's domain is no longer undone for a while on the server that made it when `DATABASE_READ_URL` points
  to a lagging replica; attaching, verifying and removing a domain decide from the primary.
- Over HTTP/2 without a `Host` header the tenant's own domain is read from `:authority`.
