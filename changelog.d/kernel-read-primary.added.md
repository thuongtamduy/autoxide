- Kernel, for module authors: `tenant.db().read_primary()` reads on the write connection without opening a
  transaction, for the few reads that must see a row committed a moment ago when reads go to a replica
  (`DATABASE_READ_URL`). Every read handle now refuses a write statement with a clear error (`open begin_write()`),
  instead of leaving it to the database. Module `webhooks` uses it when an event arrives and when it sends, instead of
  opening a write transaction just to read.
