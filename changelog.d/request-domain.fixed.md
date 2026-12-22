- Attaching a domain to another organization unit takes effect at once on the server that did it (the cached list of
  verified domains is dropped).
- Merging a tenant into another keeps its domains on its own part of the tree: a domain of the whole merged tenant is now
  attached to the unit that tenant became, instead of to the receiving tenant as a whole.
