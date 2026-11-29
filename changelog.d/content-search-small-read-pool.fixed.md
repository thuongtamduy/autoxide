- `content`: public text search now always keeps read connections free on a small read pool. A read pool of 2 or 3
  connections allows one public search at a time (suggestions then leave out posts and pages) instead of taking the
  whole pool; a pool of 1 allows one search. The server logs once per database when it lowers
  `AUTOXIDE_CONTENT_PUBLIC_SEARCH_CONCURRENCY` to fit the read pool.
- Kernel: `Database::read_pool_size()` and `TenantContext::read_pool_size()` (added with public word search) give the
  most connections of the database's read pool, so a module can keep its own concurrent reads below it; they return
  `0` instead of panicking for a value that holds no pool.
