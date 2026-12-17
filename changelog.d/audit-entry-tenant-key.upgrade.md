- Module `audit`: migration `m0006_entry_tenant_key` rebuilds `audit_entry` (new primary key `(tenant_id, id)`); on
  PostgreSQL it blocks writes to the table while it runs, and its length grows with the audit log. Servers of the
  previous version cannot write audit entries once it has run (their events are retried): stop them before
  `autoxide migrate up --all`, or replace them right after it.
