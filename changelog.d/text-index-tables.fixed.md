- Backup, tenant relocation and rollback loss estimates no longer skip a module's own SQLite virtual table just because
  its name ends in `_text`; only the kernel's own search-index tables are left out.
