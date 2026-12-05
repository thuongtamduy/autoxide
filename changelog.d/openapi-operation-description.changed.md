- OpenAPI: every operation under `/api/v1` now has a `description` besides its summary (`GET /api/v1/auth/me`,
  `GET /api/v1/auth/me/mfa`, `GET /api/v1/auth/scim/v2/Users/{id}`, `GET /api/v1/auth/scim/v2/Groups/{id}`
  had none), and `cargo xtask check` rejects an operation without one (rule `api-operation-description`).
