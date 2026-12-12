- Module `privacy`: the processing register and the impact assessment dossiers Vietnamese law asks for (processing,
  and transfer of personal data abroad) under `/api/v1/privacy/dossiers`, with MCP tools: versions, `draft` →
  `final` → `submitted` (a draft can be discarded), item-by-item JSON export, and a first draft filled from declared
  purposes, the processors register and retention periods. Required items are dated data in the rules
  (`GET /api/v1/privacy/rules`, `dossiers`), now also with the version in force from 15 November 2026 (Decree
  392/2026/ND-CP). New permissions `privacy.dossiers.read` and `privacy.dossiers.manage`.
  Creating and submitting a dossier waits for a person's approval when an AI agent calls it (REST, GraphQL and MCP).
