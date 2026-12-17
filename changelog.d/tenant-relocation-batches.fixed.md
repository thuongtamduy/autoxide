- Kernel: a split / merge resumed after a stop reports the same row counts per table as one that never stopped; the
  merged tenant's audit log is cleaned at the source in batches (each in its own transaction, resumable); the split
  plan reads only two columns of the audit log (about 2× faster on large logs). `RelocateTable::clean_from` opens its
  own transactions (`RelocationContext::begin_source`).
