- Register of data processors: modules declare, per tenant, the parties that receive personal data (AI provider,
  mail server, S3 file storage, carriers, SePay e-invoices, webhook endpoints, tracking tags) through the kernel
  trait `privacy::DataProcessors`. Module `compliance` lists them with their country
  (`GET /api/v1/compliance/processors`, MCP `compliance.processors`), lets the tenant declare a country or an
  exception (`PUT /api/v1/compliance/processors/{key}`), drafts the transfer impact assessment
  (`GET /api/v1/compliance/transfer-assessment`), records filings (`/api/v1/compliance/transfer-filings`), keeps a
  daily snapshot (`first_seen_at` starts the 60 days) and `autoxide doctor` (`compliance.cross_border`) warns about
  recipients abroad without a filing (Vietnam: Personal Data Protection Law 91/2025/QH15 Article 20, Decree
  356/2025/ND-CP Articles 17-20, legal rule `privacy.cross_border`).
- Settings `AUTOXIDE_AI_COUNTRY`, `AUTOXIDE_EMBEDDING_COUNTRY`, `AUTOXIDE_MAIL_SMTP_COUNTRY`,
  `AUTOXIDE_FILES_S3_COUNTRY` and tenant setting `mail.connection.smtp.country`: where those providers receive
  the data.
- A tenant's declaration about a processor is tied to the party and country the module named when it was made: when
  the module names another provider, mail server, webhook address or file store, the declaration stops applying
  (`declaration_stale`) and `autoxide doctor` asks to declare it again. Overriding a country the module knows needs a
  `note`. The tenant can declare `first_transfer_at`; processors seen at the tenant's first snapshot are marked
  `first_transfer_unknown` (the filing may be overdue). Processors state a `purpose`; the `files` module declares the
  placement's own file store when the tenant uses one.
- The `files` module declares the store the tenant's files really go to, read from the store itself: a placement's
  own store when it has one, named by provider and region (`Amazon S3 (us-east-1)`); a store on the server's disk is
  no recipient. `autoxide placement storage --s3-country` sets the country of an S3-compatible service.
- A processor is marked `first_transfer_unknown` only when its module had declared nothing at an earlier snapshot of
  the tenant; a processor moving abroad counts from when the snapshot saw it go abroad.
- Merging tenants joins their registers of processors by key (the earlier first sighting wins, declarations of the
  merged tenant are kept in the receiving tenant's note when both declared); splitting leaves the register with the
  source. When a processor first went abroad is set once and never moves.
- A declared `first_transfer_at` later than when the snapshot first saw the processor abroad needs a `note`. It
  does not move the due date later (`first_transfer_late`; the doctor names it).
- A processor that stopped after going abroad stays in the register with `removed_at` until a filing names it. The
  same recipient under a new key of the same module (same name and country) keeps the old dates.
- A shared SMTP server whose host has no dot appears as "SMTP server".
