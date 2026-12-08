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
