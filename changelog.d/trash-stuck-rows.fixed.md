- The daily trash purge: rows that cannot be deleted no longer hold back the other rows of the same tenant for good. A
  batch that fails is tried again in smaller parts, after the other tenants had their turn.
- The daily trash purge: a module whose purge panics or never answers for one tenant no longer stops the purge of the
  tenants after it. A call gets at most 100 rows and is cut after two minutes.
