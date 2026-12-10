- First release of Autoxide, a Rust backend core that runs on SQLite and PostgreSQL alike: REST with an OpenAPI
  description, GraphQL over the same handlers, and an MCP endpoint for AI agents, all calling the same services;
  configuration, per-module migrations with rollback, a job queue, an event outbox, multi-tenancy, permissions,
  keyset pagination, idempotent writes, errors in the RFC 9457 format with stable codes, and the `autoxide` command (serve, demo,
  migrate, upgrade, backup, restore, doctor).
- Eleven foundation modules: `auth` (accounts, sessions, roles and permissions, API keys, TOTP, OAuth for agents),
  `organizations`, `address`, `audit`, `idempotency`, `webhooks`, `files`, `mail`, `notifications` (security and
  transactional messages only), `privacy` (personal-data requests and retention) and the sample module `notes`.
- `cargo autoxide` for modules kept in their own repository (`new`, `check`), TypeScript and Python SDKs generated
  from the OpenAPI description, and a Docker image at `ghcr.io/thuongtamduy/autoxide`.
