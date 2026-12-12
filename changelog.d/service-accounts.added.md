- Module `auth`: service accounts — identities that are not people (no email, password or sign-in) and act only
  through their API keys with the roles they were given. `GET/POST /api/v1/auth/service-accounts`,
  `GET/PATCH/DELETE /api/v1/auth/service-accounts/{id}`, `GET/POST /api/v1/auth/service-accounts/{id}/api-keys`;
  permissions `auth.service_accounts.read` and `auth.service_accounts.manage`; events
  `auth.service_account_created`, `auth.service_account_updated`, `auth.service_account_deleted`; MCP tools
  `list_service_accounts`, `get_service_account`, `create_service_account`, `update_service_account`. Creating a key
  needs a recent sign-in and every permission the service account has. At most 50 per tenant, outside plan seats;
  never the `admin` role or a role that requires two-step sign-in. `GET /api/v1/auth/users` lists people only, and
  `GET /api/v1/auth/users/{id}` has a new `kind` field. Migration `m0003_service_accounts`.
- Module `privacy`: a service account cannot make a data request or give consent for itself (`privacy.not_a_person`).
