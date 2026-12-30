- Background jobs: with more than 256 tenants that always have due jobs, every tenant gets its turn; the worker goes on
  after the tenant it served last instead of starting from the same tenants in each round. Finding the tenants whose
  turn it is also costs less.
- The daily trash purge reaches every tenant in each run, however many rows other tenants have in their trash and
  whether or not those rows can be deleted.
