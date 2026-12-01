- Module `ledger` now reads and writes through the kernel data layer (records through `tenant.db()`, with the
  control-plane handle only for the jobs and `autoxide doctor` checks that look at every tenant of a database) and
  no longer depends on SeaORM. Balances, holds, payments, refunds, payouts, reconciliation, the REST API, the MCP
  tools, the error codes and the schema are unchanged.
