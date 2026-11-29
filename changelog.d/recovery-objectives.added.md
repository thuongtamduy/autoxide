- `docs/DEPLOY.md` has recovery objectives (RPO and RTO) for each way to deploy, and the restore steps for
  multi-tenant mode now use `backup --all` and `restore --placement`. A new restore drill in the test suite loses a
  tenant's own database and own file storage and brings both back with `restore --placement`, on SQLite and
  PostgreSQL.
