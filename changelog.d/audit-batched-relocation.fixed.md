- Module `audit`: a tenant split or merge reads the source audit log in batches of 1000 rows and plans a merge with
  one count query, instead of loading every row of the tenant into memory.
