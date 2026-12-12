- Module `privacy`: the tenant's legal-entity profile for personal data protection (organisation name, tax code, address,
  representative, contact, data protection unit) under `GET` / `PUT /api/v1/privacy/controller` with `ETag` /
  `If-Match`, and MCP tools `get_controller_profile` / `set_controller_profile`. Dossiers started with `prefill: true`
  copy it into the controller line of `parties` and into `protection_contacts`; completed dossiers keep their copy.
  Uses `privacy.dossiers.read` and `privacy.dossiers.manage`.
